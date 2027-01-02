"""Local process doubles only. No tests contact a tracker or use a real sample."""

import contextlib
import io
import json
import os
from pathlib import Path
import stat
import sys
import tempfile
import unittest
from unittest.mock import patch

import smoke

BUDGET = dict(version=1, sample_version=7, build=23, download_Bps=8388608, upload_Bps=1048576,
              traffic_bytes=8589934592, deadline_seconds=1800)
SUCCESS = dict(discovery="http_tracker", first_piece_ms=250, segments=[[1000, 4096], [500, 2048]],
               peak_connections=3, traffic_bytes=6600, exit_reason="complete", failure_stage=None,
               digest_verified=True, sharing_stopped=True, remaining_connections=0, remaining_handles=0)
EMPTY = dict(SUCCESS, discovery="none", first_piece_ms=None, segments=[], peak_connections=0,
             traffic_bytes=0, exit_reason="no_seed", failure_stage="discovery", digest_verified=False)
PRIVATE = "sensitive-sample-marker"


def report(**fields):
    return smoke.measure(json.dumps(dict(SUCCESS, **fields)).encode(), BUDGET)


class Measurements(unittest.TestCase):
    def test_every_tracker_combination_has_one_stable_anonymous_label(self):
        methods = (
            "http_tracker", "https_tracker", "udp_tracker",
            "http_and_https", "http_and_udp", "https_and_udp", "http_https_and_udp",
        )
        for method in methods:
            with self.subTest(method=method):
                self.assertEqual(report(discovery=method)["discovery"], method)
        for invalid in ("udp_and_https", "https_and_https", "https,udp", ["https", "udp"]):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                report(discovery=invalid)

    def test_https_partial_download_preserves_the_method_and_verified_byte_count(self):
        data = report(discovery="https_tracker", first_piece_ms=6734,
                      segments=[[8024, 262144], [202160, 3932160]], peak_connections=1,
                      traffic_bytes=4601957, exit_reason="time_limit", failure_stage="transfer",
                      digest_verified=False)
        self.assertEqual((data["discovery"], data["valid_bytes"]), ("https_tracker", 4194304))
        self.assertFalse(data["digest_verified"])

    def test_tracker_connection_timeout_and_failed_reply_are_discovery_only(self):
        for reason in ("connect_timeout", "response_failed"):
            outcome = dict(EMPTY, discovery="https_tracker", exit_reason=reason)
            self.assertEqual(report(**outcome)["exit_reason"], reason)
            with self.assertRaises(ValueError):
                report(**dict(outcome, failure_stage="transfer"))

    def test_first_delivery_and_rates_are_derived_only_from_accepted_segments(self):
        for method in smoke.DISCOVERY[1:]:
            data = report(discovery=method, first_piece_ms=100, segments=[[100, 0], [250, 4000], [327, 1000]])
            self.assertEqual(data["valid_bytes"], 5000)
            self.assertEqual(data["segment_Bps"], [0, 16000, 3058])
        self.assertEqual(report(**EMPTY)["segment_Bps"], [])

    def test_absence_of_seeds_throttling_and_network_failures_remain_distinct(self):
        for reason, stages in smoke.STAGES.items():
            if reason in ("complete", "digest_mismatch", "shutdown_failed"):
                continue
            for stage in stages:
                data = report(**dict(EMPTY, exit_reason=reason, failure_stage=stage))
                self.assertEqual((data["exit_reason"], data["failure_stage"]), (reason, stage))
                self.assertEqual(data["valid_bytes"], 0)
        self.assertFalse(report(exit_reason="digest_mismatch", failure_stage="verification",
                                digest_verified=False)["digest_verified"])
        self.assertEqual(report(exit_reason="shutdown_failed", failure_stage="shutdown",
                                remaining_handles=1)["remaining_handles"], 1)

    def test_bounded_output_and_segment_counters_accept_the_limit_and_reject_one_more(self):
        raw = json.dumps(SUCCESS).encode().ljust(smoke.MAX_REPORT)
        self.assertEqual(smoke.measure(raw, BUDGET)["valid_bytes"], 6144)
        with self.assertRaises(ValueError):
            smoke.measure(raw + b" ", BUDGET)
        valid = [[1, 1]] * smoke.MAX_SEGMENTS
        self.assertEqual(report(segments=valid, first_piece_ms=1)["valid_bytes"], len(valid))
        with self.assertRaises(ValueError):
            report(segments=valid + [[1, 1]], first_piece_ms=1)
        self.assertEqual(report(segments=[[1800000, 1]], traffic_bytes=8589934592)["valid_bytes"], 1)

    def test_peak_and_remaining_connections_obey_the_native_session_ceiling(self):
        cap = int((smoke.PROJECT / "limits/bt_session_connections.inc").read_text(encoding="ascii"))
        self.assertEqual(report(peak_connections=cap)["peak_connections"], cap)
        with self.assertRaises(ValueError):
            report(peak_connections=cap + 1)
        closing = dict(peak_connections=cap, exit_reason="shutdown_failed", failure_stage="shutdown")
        self.assertEqual(report(**closing, remaining_connections=cap)["remaining_connections"], cap)
        with self.assertRaises(ValueError):
            report(**closing, remaining_connections=cap + 1)

    def test_missing_fields_unknown_keys_duplicates_or_raw_text_never_form_a_report(self):
        for key in SUCCESS:
            raw = json.dumps({name: value for name, value in SUCCESS.items() if name != key})
            with self.assertRaises(ValueError):
                smoke.measure(raw.encode(), BUDGET)
        normal = json.dumps(SUCCESS).encode()
        for raw in (b"null", b"false", b"[]", b"\xff", b'"text"', b'{"peak_connections":1,' + normal[1:],
                    normal + b"\nlog", normal + normal):
            with self.assertRaises(ValueError):
                smoke.measure(raw, BUDGET)
        for item in (dict(endpoint=PRIVATE), dict(exit_reason=PRIVATE), dict(failure_stage=PRIVATE),
                     dict(discovery=PRIVATE), dict(exit_reason=[]), dict(segments=[[10, PRIVATE]])):
            with self.assertRaises(ValueError):
                report(**item)

    def test_inconsistent_budgets_digests_counts_or_shutdown_never_qualify_as_success(self):
        for item in (
            dict(traffic_bytes=6143), dict(traffic_bytes=8589934593), dict(traffic_bytes=-1),
            dict(peak_connections=0), dict(discovery="none"),
            dict(remaining_handles=1), dict(remaining_connections=2), dict(sharing_stopped=False),
            dict(remaining_connections=True), dict(segments=[[1, 1, 1]]), dict(segments=[[0, 1]]),
            dict(segments=[[1800000, 25], [1, 0]]), dict(segments=[[10, -1]]), dict(segments=[]),
            dict(first_piece_ms=None), dict(first_piece_ms=1001), dict(first_piece_ms=1.0),
            dict(first_piece_ms=False), dict(segments=[[500, 0], [500, 1]]),
            dict(remaining_handles=0.0), dict(digest_verified=False), dict(digest_verified=1),
            dict(exit_reason="no_seed", failure_stage="transfer", digest_verified=False),
            dict(exit_reason="shutdown_failed", failure_stage="shutdown"),
        ):
            with self.subTest(item=item), self.assertRaises(ValueError):
                report(**item)


class ManualRun(unittest.TestCase):
    def setUp(self):
        workspace = tempfile.TemporaryDirectory()
        self.addCleanup(workspace.cleanup)
        self.host = Path(workspace.name).resolve() / ("host " + PRIVATE)
        self.directory = self.host.parent / "reports"
        self.options = ["--host", str(self.host), "--approved-public-sample", "7", "--build", "23",
                        "--directory", str(self.directory)]

    def program(self, body):
        self.host.write_text(f"#!{sys.executable}\nimport json,os,sys,time\n" + body + "\n")
        self.host.chmod(0o700)

    def run_cli(self, expected, *extra):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            status = smoke.main(self.options + list(extra))
        emitted = out.getvalue() + err.getvalue()
        self.assertNotIn(PRIVATE, emitted)
        self.assertNotIn(str(self.host.parent), emitted)
        self.assertEqual(status, expected, emitted)
        return out.getvalue().strip()

    def records(self):
        saved = []
        for path in self.directory.rglob("*.json"):
            self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o600)
            data = path.read_text()
            self.assertNotIn(PRIVATE, data)
            self.assertNotIn(str(self.host.parent), data)
            saved.append(json.loads(data))
        self.assertFalse(list(self.directory.rglob("*.tmp")))
        return saved

    def test_only_the_approved_numeric_sample_and_finite_budget_reach_the_local_host(self):
        self.program(f"""
assert len(sys.argv) == 1
assert json.load(sys.stdin) == {BUDGET!r}
assert 'SAMPLE_SECRET' not in os.environ
print({PRIVATE!r}, file=sys.stderr)
print({json.dumps(SUCCESS)!r})
""")
        with patch.dict(os.environ, {"SAMPLE_SECRET": PRIVATE}):
            self.assertEqual(self.run_cli(0), "complete")
        saved, = self.records()
        self.assertIn("started_utc", saved)
        self.assertIn("platform", saved)
        self.assertEqual(saved["budget"], BUDGET)
        self.assertEqual(saved["valid_bytes"], 6144)
        self.assertEqual(saved["segment_Bps"], [4096, 4096])

    def test_https_and_udp_survive_the_complete_archive_path(self):
        data = dict(SUCCESS, discovery="https_and_udp")
        self.program(f"print({json.dumps(data)!r})")
        self.assertEqual(self.run_cli(0), "complete")
        saved, = self.records()
        self.assertEqual(saved["discovery"], "https_and_udp")
        self.assertEqual(saved["valid_bytes"], 6144)

    def test_weekly_runs_do_not_repeat_early_and_changes_can_trigger_a_manual_recheck(self):
        self.program(f"print({json.dumps(SUCCESS)!r})")
        self.assertEqual(self.run_cli(0), "complete")
        self.program(f"print({json.dumps(EMPTY)!r})")
        self.assertEqual(self.run_cli(0), "not_due")
        self.assertEqual(len(self.records()), 1)
        self.assertEqual(self.run_cli(1, "--now"), "no_seed")
        for option, replacement in (("--build", "24"), ("--approved-public-sample", "8")):
            index = self.options.index(option) + 1
            previous = self.options[index]
            self.options[index] = replacement
            self.assertEqual(self.run_cli(1), "no_seed")
            self.options[index] = previous
        for path in self.directory.rglob("*.json"):
            os.utime(path, (0, 0))
        self.assertEqual(self.run_cli(1), "no_seed")
        self.assertEqual(len(self.records()), 5)

    def test_concurrent_runs_cannot_send_a_duplicate_probe_even_when_forced(self):
        self.program(f"print({json.dumps(SUCCESS)!r})")
        self.run_cli(0)
        directory = next(self.directory.rglob("*.json")).parent
        lock = os.open(directory, os.O_DIRECTORY)
        self.addCleanup(os.close, lock)
        smoke.fcntl.flock(lock, smoke.fcntl.LOCK_EX)
        with patch.object(smoke, "read_host") as probe:
            self.run_cli(2, "--now")
            probe.assert_not_called()
        self.assertEqual(len(self.records()), 1)

    def test_overriding_budgets_sends_only_the_requested_finite_counters(self):
        budget = dict(BUDGET, deadline_seconds=3600, traffic_bytes=16 << 30,
                      download_Bps=1431655764, upload_Bps=1)
        self.program(f"assert json.load(sys.stdin) == {budget!r}\nprint({json.dumps(SUCCESS)!r})")
        self.run_cli(0, "--deadline-seconds", "3600", "--traffic-bytes", str(16 << 30),
                     "--download-Bps", "1431655764", "--upload-Bps", "1")
        self.assertEqual(self.records()[0]["budget"], budget)

    def test_bad_hosts_and_large_or_malformed_responses_leave_only_a_fixed_failure_label(self):
        for code, reason in [
            (f"print({PRIVATE!r})", "invalid_report"),
            (f"print({PRIVATE!r} * 100000)", "invalid_report"),
            (f"print({json.dumps(dict(SUCCESS, token=PRIVATE))!r})", "invalid_report"),
            (f"print({PRIVATE!r}, file=sys.stderr); sys.exit(2)", "host_failed"),
        ]:
            self.program(code)
            self.assertEqual(self.run_cli(1, "--now"), reason)
        for saved in self.records():
            self.assertEqual(set(saved), {"platform", "started_utc", "budget", "exit_reason", "failure_stage"})
            self.assertEqual(saved["failure_stage"], "host")

    def test_a_stalled_host_is_reaped_and_cannot_claim_that_resources_were_drained(self):
        self.program("time.sleep(10)")
        with patch.object(smoke.selectors.DefaultSelector, "select", return_value=[]):
            self.assertEqual(self.run_cli(1), "host_timeout")
        record, = self.records()
        self.assertNotIn("sharing_stopped", record)

    def test_unapproved_or_ambiguous_input_never_executes_the_host_or_records_user_text(self):
        self.program("raise AssertionError")
        with patch.object(smoke, "read_host") as probe:
            self.run_cli(2, "--approved-public-sample=8")
            for option, value in [
                ("--approved-public-sample", "0"), ("--approved-public-sample", "65536"),
                ("--deadline-seconds", "3601"), ("--traffic-bytes", "0"),
                ("--download-Bps", "1431655765"), ("--upload-Bps", "1431655765"),
                ("--download-Bps", "0"), ("--upload-Bps", "-1"), ("--interval-hours", "0"),
                ("--build", PRIVATE), ("--host", PRIVATE), ("--url", PRIVATE),
            ]:
                if option in self.options:
                    index = self.options.index(option) + 1
                    previous = self.options[index]
                    self.options[index] = value
                    self.run_cli(2)
                    self.options[index] = previous
                else:
                    self.run_cli(2, option, value)
            self.options = ["--host", str(self.host), "--build", "23"]
            self.run_cli(2)
            probe.assert_not_called()
        self.assertEqual(self.records(), [])


if __name__ == "__main__":
    unittest.main()
