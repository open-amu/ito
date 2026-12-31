"""Pressure, missing observations and late successes must survive reporting."""

from io import BytesIO
from pathlib import Path
from unittest import TestCase
from unittest.mock import patch

from check import FIELDS, download_slots, parse, percentiles


def fixed(active=None, smoke=True, failures=0, timed=False, admission=15):
    if active is None:
        active = download_slots()
    offered = 200 if smoke else 60000
    paused = [1] * active
    sample = BytesIO()
    for index in range(offered):
        slot = index % active
        if index < failures:
            record = f"motion {index} 1 0 0 0 0 1"
        else:
            late = int(index == failures and timed)
            accepted = 1_000_000_000 if late else admission
            record = f"motion {index} 1 {paused[slot]} {accepted} {accepted+5} 20 {2 * late}"
            paused[slot] ^= 1
        sample.write((record + "\n").encode())
    sample.write(b"stop 23\n" * active)
    events = 2 * (offered - failures)
    total = active if smoke else 10000
    sample.write(f"complete {total} {active} {offered} {events} {events//10}\n".encode())
    return sample.getvalue()


class Control(TestCase):
    def test_real_control_uses_every_download_slot_and_rejects_a_reserved_slot(self):
        with patch.object(Path, "read_text", return_value="7\n"):
            evidence = fixed(7)
            data = parse(BytesIO(evidence), "real", True)
            self.assertEqual((data["active"], data["stop_ns"]), (7, [23] * 7))
            # Cycling four uneven lanes independently resumed slot seven here.
            wrong = evidence.replace(b"motion 14 1 1 ", b"motion 14 1 0 ", 1)
            with self.assertRaises(ValueError):
                parse(BytesIO(wrong), "real", True)
            for other in (6, 8):
                with self.assertRaises(ValueError):
                    parse(BytesIO(fixed(other)), "real", True)
            self.assertEqual(parse(BytesIO(fixed(100)), "fake", True)["active"], 100)

    def test_real_control_rejects_a_slot_limit_outside_the_native_range(self):
        evidence = fixed()
        for invalid in ("0", "-1", "256"):
            with patch.object(Path, "read_text", return_value=invalid), self.assertRaises(ValueError):
                parse(BytesIO(evidence), "real", True)

    def test_smoke_cannot_claim_p99_or_a_baseline_pass(self):
        self.assertEqual(download_slots(), 8)
        for active, mode in ((download_slots(), "real"), (100, "fake")):
            data = parse(BytesIO(fixed(active)), mode, True)
            self.assertLessEqual(set(data), FIELDS)
            self.assertEqual((data["active"], data["records"], len(data["stop_ns"])), (active,) * 3)
            self.assertEqual((data["offered"], data["completed"]), (200, 200))
            self.assertEqual(data["paused_p95_ns"], 20)
            self.assertEqual(data["stop_p95_ns"], 23)
            self.assertEqual(data["notified_p50_ns"], 20)
            self.assertEqual(data["slow_events"], 40)
            self.assertNotIn("admission_pass", data)
            self.assertNotIn("accepted_p99_ns", data)
            self.assertEqual(data["ipc"], 0)

    def test_999_durations_with_missing_samples_cannot_report_p99(self):
        self.assertNotIn("stop_p99_ns", percentiles("stop", range(1000)))
        self.assertEqual(percentiles("stop", range(1001))["stop_p99_ns"], 990)

    def test_the_deadline_includes_queueing_and_preserves_late_successes(self):
        data = parse(BytesIO(fixed(failures=2, timed=True)), "real", True)
        self.assertEqual(data["timeouts"], 1)
        self.assertEqual(data["rejected"], 2)
        self.assertEqual(data["accepted"], 198)
        self.assertEqual(data["events"], 396)
        self.assertEqual(data["outcome"][:4], [1, 1, 2, 0])
        self.assertEqual(data["accepted_ns"][2], 1_000_000_000)

    def test_exactly_a_tenth_percent_rejected_is_over_budget_and_100_ms_p99_is_allowed(self):
        for failures, admission, passed in ((59, 100_000_000, 1), (60, 5, 0), (0, 100_000_001, 0)):
            evidence = fixed(100, False, failures, admission=admission)
            data = parse(BytesIO(evidence), "fake", False)
            self.assertLessEqual(set(data), FIELDS)
            self.assertEqual(data["admission_pass"], passed)
            self.assertEqual(data["accepted_p99_ns"], admission)
            self.assertNotIn("stop_p99_ns", data)

    def test_wrong_ordinal_intent_rate_or_drainage_never_counts_as_a_control_run(self):
        evidence = fixed()
        for old, new in ((b"motion 1 ", b"motion 2 "), (b"1 1 15", b"1 0 15"),
                         (b"15 20 20", b"15 12 20"), (b"stop 23", b"stop 0"),
                         (b"200 400 40", b"200 400 39"), (b"15 20", b"15 private")):
            with self.assertRaises(ValueError):
                parse(BytesIO(evidence.replace(old, new, 1)), "real", True)
        for altered in (evidence[:-1], evidence + b"\n", evidence + b"private\n"):
            with self.assertRaises(ValueError):
                parse(BytesIO(altered), "real", True)
        with self.assertRaises(ValueError):
            parse(BytesIO(evidence), "fake", True)
        with self.assertRaises(ValueError):
            parse(BytesIO(evidence), "real", False)


class SlowConsumer(TestCase):
    def setUp(self):
        self.records = b"".join(f"change {index} 1\n".encode() for index in range(200))

    def test_resumed_and_expired_cursors_require_distinct_evidence(self):
        for mode, suffix in (("retained", b"64 128 0"), ("trimmed", b"0 0 1")):
            data = parse(BytesIO(self.records + b"watch 200 1000 " + suffix + b" 2000000000 1\n"),
                         mode, True)
            self.assertLessEqual(set(data), FIELDS)
            self.assertEqual(data["rebuilt"], int(mode == "trimmed"))
            self.assertEqual(data["progress_updates"], 1000)
            self.assertEqual(data["statuses"], 0 if mode == "trimmed" else 64)
            self.assertEqual(data["accepted_ns"], [1] * 200)

    def test_a_short_pause_or_overflow_cannot_replace_a_slow_consumer_observation(self):
        for ending in (b"65 128 0 2000000000", b"64 129 0 2000000000",
                       b"64 128 0 1999999999", b"0 0 1 2000000000"):
            with self.assertRaises(ValueError):
                parse(BytesIO(self.records + b"watch 200 1000 " + ending + b" 1\n"), "retained", True)
