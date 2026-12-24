"""Keep the rejected window intact and retry only measurement failures."""

from dataclasses import replace
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from bench.baseline import budget, groups, report, session
from bench.network.contention import check


def stalled(cost):
    rows = [dict(second=i, elapsed_ns=i * 1_000_000_000, accepted_bytes=0, upload_bytes=0,
                 meter_bytes=0, service_ns=0, sample_ns=0, batches=[0] * 65) for i in range(76)]
    rows[15]["sample_ns"] = 300_000_000
    rows[-1]["sample_ns"] = cost - rows[15]["sample_ns"]
    observed = dict(timeline=rows, length=64 * budget.GIB, warmup=15, meter_bytes=0)
    observed.update(check.assess(observed, "download"))
    return observed


class SamplingGate(unittest.TestCase):
    def collect(self, *, compare=False, smoke=False, first_cost=600_000_000):
        group = replace(groups.GROUPS["load-1m-download-owner"], smoke=smoke)
        calls = []

        def launch(program, group, name, directory, fixtures):
            calls.append(name)
            return stalled(first_cost if len(calls) == 1 else 600_000_000), check.FIELDS

        with tempfile.TemporaryDirectory() as tmp, \
                patch.object(session, "launch", side_effect=launch), \
                patch.object(session.preflight, "inspect", return_value={"valid": True}), \
                patch.object(session.rusage, "device_written", return_value=100):
            root = Path(tmp)
            programs = ["new", "old"] if compare else ["new"]
            result = session.run(group, programs, report.Report(root), root,
                                 budget.Budget(0, budget.GIB), 1, budget.RATE_LIMIT, host=root)
            rows = [json.loads(line)[group.name]
                    for line in (root / "samples.jsonl").read_text().splitlines()]
        return result, rows, calls

    def test_a_full_percent_and_no_traffic_are_diagnostic_without_a_retry(self):
        result, rows, calls = self.collect()
        self.assertEqual((result["decision"], calls), ("diagnostic", ["managed"]))
        self.assertEqual(rows[0]["result"], "valid")
        trial = rows[0]["observations"]["managed"]
        self.assertTrue(trial["sampling_ok"])
        self.assertFalse(trial["valid"])

    def test_one_extra_nanosecond_keeps_both_timelines_and_repeats_the_pair_at_the_tail(self):
        result, rows, calls = self.collect(compare=True, first_cost=600_000_001)
        self.assertEqual(result["samples"], 5)
        self.assertEqual([row["round"] for row in rows], [1, 2, 3, 4, 5, 1])
        self.assertEqual(rows[0]["result"], "sampling")
        self.assertEqual(calls[:2], ["managed", "reference"])
        self.assertEqual(calls[-2:], calls[:2])
        evidence = rows[0]["observations"]
        self.assertTrue(evidence["reference"]["sampling_ok"])
        self.assertFalse(evidence["managed"]["sampling_ok"])
        self.assertEqual(evidence["managed"]["timeline"][-1]["sample_ns"], 300_000_001)
        self.assertTrue(all(row["result"] == "valid" for row in rows[1:]))

    def test_smoke_retains_expensive_probes_without_producing_a_baseline(self):
        result, rows, calls = self.collect(smoke=True, first_cost=600_000_001)
        self.assertEqual((result["decision"], calls), ("diagnostic", ["managed"]))
        self.assertFalse(rows[0]["observations"]["managed"]["sampling_ok"])
