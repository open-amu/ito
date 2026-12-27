"""Only a helper batch that passes both orders and both confirmations can replace A."""

import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

from bench.file_io import batches, stalls as run
from bench.file_io.test_stalls import rounds, trace

ORDER = (128, 32, 8, 8, 32, 128)
LIMIT = 50_000_000


def sample(batch, rate=150):
    row = trace()
    count = row["blocks"] * (rate // 50)
    # Keep simulated early flushes outside both owner syncs even at 8 MiB.
    starts = (i * 45_000_000 for i in range(1, count // (batch * 64) + 1))
    early = [[start, start + 100] for start in starts]
    return dict(row, arm="B", rate=rate, batch_mib=batch, blocks=count, early=early,
                process_write_bytes=count * run.BLOCK, scattered_first_piece=run.FIRST[rate],
                eof_bytes=rate * 70 * run.MIB)


def high():
    return [dict(row, batch_mib=batch, write_wait_ns=[1, 2, LIMIT])
            for row, batch in zip(rounds([("B", 150)] * 6), ORDER)]


class Selection(unittest.TestCase):
    def test_the_largest_batch_must_clear_both_checkpoints_and_both_waits_in_both_orders(self):
        rows = high()
        self.assertEqual(batches.select(rows), 128)
        rows[5]["checkpoint_ns"][0] = LIMIT
        self.assertEqual(batches.select(rows), 32)
        rows[1]["read_wait_ns"][-1] += 1
        self.assertEqual(batches.select(rows), 8)
        rows[3]["write_wait_ns"][-1] += 1
        self.assertIsNone(batches.select(rows))

    def test_slow_service_never_relaxes_the_deadline(self):
        rows = high()
        rows[0]["write_ns"][-1] = rows[0]["write_wait_ns"][-1] = 55_000_000
        self.assertEqual(batches.select(rows), 32)

    def test_wrong_order_rate_or_writer_cannot_qualify_even_when_all_times_pass(self):
        rows = high()
        for invalid in (rows[:-1], rows[:3] * 2, [dict(rows[0], rate=50)] + rows[1:],
                        [dict(rows[0], arm="A")] + rows[1:]):
            with self.assertRaises(ValueError):
                batches.select(invalid)

    def test_the_receipt_requires_the_requested_batch_and_every_complete_trigger(self):
        for batch in (128, 32, 8):
            row = sample(batch)
            result = run.receipt(row, "B", 150, scattered=True, batch_mib=batch)
            self.assertEqual(result["batch_mib"], batch)
            row["early"].pop()
            with self.assertRaises(ValueError):
                run.receipt(row, "B", 150, scattered=True, batch_mib=batch)
        row = sample(32)
        del row["batch_mib"]
        for invalid in (row, dict(row, batch_mib=32.0), dict(row, batch_mib=8)):
            with self.assertRaises(ValueError):
                run.receipt(invalid, "B", 150, scattered=True, batch_mib=32)
        with self.assertRaises(ValueError):
            run.receipt(sample(64), "B", 150, scattered=True, batch_mib=64)

    def test_old_modes_reject_even_an_explicit_128_mib_receipt(self):
        row = sample(128)
        with self.assertRaises(ValueError):
            run.receipt(row, "B", 150, scattered=True)
        del row["scattered_first_piece"], row["eof_bytes"]
        with self.assertRaises(ValueError):
            run.receipt(row, "B", 150)


class Comparison(unittest.TestCase):
    def test_the_batch_comparison_requires_its_own_explicit_run(self):
        with (patch.object(sys, "platform", "win32"), patch("builtins.print"),
              patch.object(run, "power") as power, patch.object(run, "measure", return_value={}) as measure,
              patch.object(run.diagnostic, "prepare", return_value=("worker", Path("parent"))),
              patch.object(run.tempfile, "mkdtemp", return_value="output")):
            for flags in (["--batches"], ["--run", "--scattered", "--batches"]):
                with patch.object(sys, "argv", ["stalls", *flags]), self.assertRaises(ValueError):
                    run.main()
            power.assert_not_called()
            with patch.object(sys, "argv", ["stalls", "--run", "--batches"]):
                run.main()
            measure.assert_called_once_with("worker", Path("output"), scattered=True, compare_batches=True)

    def compare(self, samples, confirmation=None):
        expected = [(150, batch) for batch in ORDER]
        if confirmation is not None:
            expected += [(50, confirmation)] * 2
        with (tempfile.TemporaryDirectory() as folder, patch.object(run, "power"), patch("builtins.print"),
              patch.object(run.shutil, "disk_usage") as disk, patch.object(run.counters, "run") as child):
            disk.return_value.free = 20 << 30
            child.side_effect = samples
            result = run.measure("worker", Path(folder), scattered=True, compare_batches=True)
            log = (Path(folder) / "arms.jsonl").read_bytes().splitlines()
        self.assertEqual([c.args[2] for c in child.call_args_list],
                         [f"B {rate} scattered {batch}" for rate, batch in expected])
        self.assertEqual(len({c.args[1] for c in child.call_args_list}), len(expected))
        self.assertEqual(len(log), 2 * len(expected))
        attempts = [json.loads(line) for line in log[::2]]
        self.assertEqual([(a["planned_bytes"], a["batch_mib"]) for a in attempts],
                         [(rate * 70 * run.MIB, batch) for rate, batch in expected])
        self.assertEqual(result["written_bytes"], sum(r["blocks"] for r in samples) * run.BLOCK)
        return result["choice"], result["batch_mib"]

    def test_no_qualifier_stops_after_six_high_rate_payloads(self):
        rows = [sample(batch) for batch in ORDER]
        for row in rows[:3]:
            row["checks"][1][2] = row["checks"][1][0] + LIMIT
        self.assertEqual(self.compare(rows), ("A", None))

    def test_only_the_largest_qualifier_gets_two_confirmations_without_fallback(self):
        rows = [sample(batch) for batch in ORDER]
        rows[-1]["checks"][1][2] = rows[-1]["checks"][1][0] + LIMIT
        for failure in (None, 0, 1):
            low = [sample(32, 50), sample(32, 50)]
            if failure is not None:
                low[failure]["wait_ns"][-1] = LIMIT + 1
                low[failure]["worst"] = [0, LIMIT, LIMIT + 1]
            expected = ("B", 32) if failure is None else ("A", None)
            self.assertEqual(self.compare(rows + low, 32), expected)

    def test_a_bad_receipt_stops_the_comparison_and_retains_the_failed_attempt(self):
        with (tempfile.TemporaryDirectory() as folder, patch.object(run, "power"), patch("builtins.print"),
              patch.object(run.shutil, "disk_usage") as disk, patch.object(run.counters, "run") as child):
            disk.return_value.free = 20 << 30
            child.side_effect = [sample(128), sample(8)]
            with self.assertRaises(ValueError):
                run.measure("worker", Path(folder), scattered=True, compare_batches=True)
            self.assertEqual(child.call_count, 2)
            log = (Path(folder) / "arms.jsonl").read_bytes().splitlines()
            self.assertEqual(json.loads(log[2])["planned_bytes"], 10500 * run.MIB)
            self.assertEqual(json.loads(log[3])["batch_mib"], 8)
