"""A fast diagnostic needs all samples and exact disk ordering to be credible."""

import csv
import io
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

import contention
from linkage import check_linkage
from test_linkage import ELF_SYMBOLS, linux


def records():
    """One trial per cell with realistic 16 KiB host requests."""
    rows = []
    for size in contention.WIDTHS:
        blocks = size // 16384
        for pieces in (1, 2):
            for name in contention.NORMAL + contention.STRESS:
                total, ahead = contention.requests(name, size)
                rows.append([blocks, size, pieces, name, 0, 1, 2, 3, 4, pieces * blocks,
                             total, ahead, 0])
    return rows


def report(rows):
    data = io.StringIO()
    writer = csv.writer(data)
    writer.writerow(contention.COLUMNS)
    writer.writerows(rows)
    return contention.summarize(data.getvalue(), 1, 1)


class ContentionTests(unittest.TestCase):
    def test_disk_probe_audits_and_runs_only_the_host_executable_from_this_build(self):
        for host, name in (("win32", "probe_contention.exe"), ("linux", "probe_contention")):
            with self.subTest(host=host), tempfile.TemporaryDirectory() as folder:
                build = Path(folder).resolve()
                (build / "probe").mkdir()
                probe = build / "probe" / name
                probe.touch()
                with patch.object(sys, "platform", host), patch.dict(os.environ, CARGO_BUILD_JOBS="1"), \
                        patch.object(contention, "prepare", return_value=host), \
                        patch.object(contention, "capture", return_value=""), \
                        patch.object(contention, "artifacts", return_value=(None, build)), \
                        patch.object(contention, "audit"), patch.object(contention, "run") as run, \
                        patch.object(contention.subprocess, "run") as execute:
                    contention.check(verification=True)
                    run.assert_called_with(sys.executable, "-B", "tools/native/linkage.py", "--disk", str(probe))
                    execute.assert_called_once_with([str(probe), "verify", "256"], check=True, timeout=120)
                    probe.unlink()
                    with self.assertRaises(FileNotFoundError):
                        contention.check(verification=True)
                    execute.assert_called_once()

    def test_quantiles_only_with_enough_observations(self):
        self.assertEqual(contention.quantiles([5, 7, 1, 3, 10]), {"p50": 5})
        self.assertEqual(contention.quantiles(range(100, 0, -1)),
                         {"p50": 50, "p95": 95, "p99": 99})

    def test_cross_piece_and_fence_orders_are_independent_of_elapsed_time(self):
        summary = report(records())
        self.assertEqual(len(summary), 72)
        large = {row["case"]: (row["upload_reads"], row["upload_reads_before_play"])
                 for row in summary if row["piece_bytes"] == 4 << 20 and row["play_pieces"] == 2}
        self.assertEqual(large["cold32"], (4, 1))
        self.assertEqual(large["warm32"], (0, 0))
        self.assertEqual(large["write_flush32"], (4, 1))
        self.assertEqual(large["flush32"], (4, 4))
        self.assertEqual(large["AB32"], (8, 1))
        self.assertEqual(large["AB_flush32"], (8, 8))
        self.assertEqual(large["revoke_flush32"], (1, 1))

    def test_refilling_each_alternating_request_is_rejected_even_with_a_flush(self):
        rows = records()
        trial = next(row for row in rows if row[1] == 4 << 20 and row[3] == "AB_flush32")
        trial[-3:-1] = [128, 128]
        with self.assertRaises(ValueError):
            report(rows)

    def test_missing_duplicate_inconsistent_or_non_finite_samples_are_rejected(self):
        rows = records()
        for changed in (rows[:-1], rows + rows[:1], rows + [[0]], []):
            with self.assertRaises(ValueError):
                report(changed)
        for column, value in (("iteration", 1), ("enqueue_us", -1), ("first_callback_us", "NaN"),
                              ("last_callback_us", "inf"), ("last_callback_us", 2),
                              ("upload_io", 0), ("play_io", 0), ("upload_io_before_play", 1),
                              ("upload_callbacks_before_play", 33)):
            rows = records()
            rows[-1][contention.COLUMNS.index(column)] = value
            with self.subTest(column=column), self.assertRaises(ValueError):
                report(rows)

    def test_disk_diagnostics_require_both_production_queue_and_upload_path(self):
        base = "\n".join(ELF_SYMBOLS.splitlines()[:2]) + "\n"
        jobs = "0000000000001000 T ito::native::disk::Jobs::submit(int)\n"
        upload = "0000000000002000 T ito::native::disk::Interface::upload(int)\n"
        check_linkage("linux", linux(), base + jobs + upload, disk=True)
        for incomplete in (base + jobs, base + upload, ELF_SYMBOLS, jobs + upload):
            with self.assertRaises(ValueError):
                check_linkage("linux", linux(), incomplete, disk=True)
        with self.assertRaises(ValueError):
            check_linkage("linux", linux(), base + jobs + upload)
