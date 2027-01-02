"""The CI artifact is a typed per-run report, never a copy of subprocess output."""

from contextlib import nullcontext
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import wan
import wan_evidence as evidence


ROWS = [
    b"ITO_WAN phase=first_piece bytes=16384 elapsed_us=100",
    b"ITO_WAN phase=recheck bytes=65536 elapsed_us=20",
    b"ITO_WAN phase=download bytes=196608 elapsed_us=187500",
    b"ITO_WAN phase=upload bytes=262144 elapsed_us=250000",
    b"ITO_WAN phase=revoke bytes=0 elapsed_us=123",
]


FAULTS = [
    b"ITO_WAN phase=http_cancel bytes=0 elapsed_us=100",
    b"ITO_WAN phase=udp_retry bytes=0 elapsed_us=15000100",
]

LINKS = [b"ITO_LINK tcp=passed", b"..ITO_LINK utp=passed",
         b"test wan::local ... ITO_LINK discovery=passed"]
CONTRACTS = [b"ITO_LINK dht_download=passed", b"ITO_LINK shared_dht=passed",
             b"ITO_LINK managed_dht=passed", b"ITO_LINK v2_discovery=passed",
             b"ITO_LINK dht_ipv6=passed", b"ITO_LINK dht_nat=passed",
             b"ITO_LINK dht_announcement=passed",
             b"ITO_LINK independent_pex=passed", b"ITO_LINK tracker_ipv6=passed",
             b"ITO_LINK outbound_ipv6=passed", b"ITO_LINK listener_replacement=passed",
             b"ITO_LINK managed_listener=passed", b"ITO_LINK managed_ports=passed",
             b"ITO_LINK slow_handshake=passed", b"ITO_LINK network_switch=passed",
             b"ITO_LINK private_listener=passed", b"ITO_LINK utp_out=passed",
             b"ITO_LINK socks5=passed", b"ITO_LINK mapping_stop=passed",
             b"ITO_LINK mapping_renew=passed", b"ITO_LINK mapping_close=passed",
             b"ITO_LINK mapping_pause=passed", b"ITO_LINK mapping_flush=passed",
             b"ITO_LINK listener_backoff=passed", b"ITO_LINK managed_profile=passed",
             b"ITO_LINK managed_announce=passed", b"ITO_LINK managed_reconnect=passed",
             b"ITO_LINK managed_upload=passed", b"ITO_LINK task_limits=passed",
             b"ITO_LINK local_edits=passed", b"ITO_LINK managed_capacity=passed"]


LIMIT = b"ITO_WAN phase=task_limit bytes=196608 elapsed_us=8000000"
PLAIN = ROWS + FAULTS + [LIMIT] + LINKS + CONTRACTS
PLAIN_TESTS = 1 + len(FAULTS) + len(LINKS) + len(CONTRACTS)


class EvidenceTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)

    def test_harness_progress_may_share_lines_but_values_are_strictly_typed(self):
        rows = []
        data = b"test wan::sample ... " + b"\n...".join(ROWS) + b"\n" + ROWS[-1]
        evidence.samples(data, rows)
        self.assertEqual({row["phase"] for row in rows}, evidence.PHASES)
        self.assertEqual(len(rows), 6)
        for row in rows:
            if row["phase"] in ("download", "upload"):
                self.assertEqual(row["mib_per_s"], 1.0)
            else:
                self.assertNotIn("mib_per_s", row)

    def test_syntax_overflow_and_count_limits_fail_instead_of_truncating(self):
        for invalid in [
            b"ITO_WAN phase=udp_retry bytes=0 elapsed_us=14999999",
            b"ITO_WAN phase=http_cancel bytes=3 elapsed_us=100",
            b"ITO_WAN phase=unknown bytes=1 elapsed_us=2",
            b"ITO_WAN phase=download bytes=-1 elapsed_us=2",
            b"ITO_WAN phase=download bytes=1 elapsed_us=0",
            b"ITO_WAN phase=revoke bytes=18446744073709551616 elapsed_us=1",
            b"ITO_WAN phase=upload bytes=1 elapsed_us=18446744073709551616",
            ROWS[0] + b" token=unexpected",
            b"data=" + ROWS[0],
            *[b"ITO_WAN phase=" + p.encode() + b" bytes=0 elapsed_us=1"
              for p in evidence.PHASES - {"revoke"}],
        ]:
            with self.subTest(line=invalid), self.assertRaises(ValueError):
                evidence.samples(invalid, [])
        evidence.samples(b"x" * evidence.MAX_OUTPUT, [])
        with self.assertRaises(ValueError):
            evidence.samples(b"x" * (evidence.MAX_OUTPUT + 1), [])
        rows = []
        evidence.samples(b"\n".join([ROWS[0]] * evidence.MAX_SAMPLES), rows)
        with self.assertRaises(ValueError):
            evidence.samples(ROWS[0], rows)

    def test_each_phase_is_required_even_on_a_zero_exit_status(self):
        for omitted in ROWS:
            data = b"\n".join(line for line in ROWS if line != omitted)
            result = subprocess.CompletedProcess([], 0, data)
            with (self.subTest(omitted=omitted), patch.object(subprocess, "run", return_value=result),
                  self.assertRaisesRegex(ValueError, "missing WAN phases")):
                evidence.collect(["fixture"], {}, {})

    def test_task_limit_has_one_bounded_payload_measurement_on_plain_only(self):
        rows = []
        evidence.samples(LIMIT, rows)
        self.assertEqual(rows, [{"phase": "task_limit", "bytes": 196608,
                                 "elapsed_us": 8000000, "mib_per_s": 0.023438}])
        for invalid in (LIMIT.replace(b"196608", b"196607"), LIMIT.replace(b"8000000", b"6999999"),
                        LIMIT.replace(b"8000000", b"15000000"), LIMIT + b"\n" + LIMIT):
            with self.subTest(line=invalid), self.assertRaises(ValueError):
                evidence.samples(invalid, [])
        raw = b"\n".join(ROWS + [LIMIT])
        with (patch.object(subprocess, "run", return_value=subprocess.CompletedProcess([], 0, raw)),
              self.assertRaisesRegex(ValueError, "unexpected WAN phases")):
            evidence.collect(["fixture"], {}, {"mode": "netem", "listed_tests": 1})

    def test_plain_link_requires_actual_fault_and_task_observations_even_when_all_transfers_pass(self):
        for omit in FAULTS + [LIMIT]:
            data = b"\n".join(row for row in PLAIN if row != omit)
            result = subprocess.CompletedProcess([], 0, data)
            with (self.subTest(omit=omit), patch.object(subprocess, "run", return_value=result),
                  self.assertRaisesRegex(ValueError, "missing WAN phases")):
                evidence.collect(["fixture"], {}, {"mode": "plain"})
        with patch.object(subprocess, "run", return_value=subprocess.CompletedProcess(
                [], 0, b"\n".join(ROWS))), patch("builtins.print"):
            report = {"mode": "netem", "listed_tests": 1}
            evidence.collect(["fixture"], {}, report)
            self.assertEqual(report["verified_tests"], 1)

    def test_missing_plain_contracts_fail_even_if_libtest_exits_successfully(self):
        for omitted in (CONTRACTS, *([row] for row in CONTRACTS)):
            data = b"\n".join(row for row in PLAIN if row not in omitted)
            data += b"\nITO_WIRE request=4 reply=4"
            result = subprocess.CompletedProcess([], 0, data)
            with (self.subTest(omitted=omitted), patch.object(subprocess, "run", return_value=result),
                  patch("builtins.print"), self.assertRaisesRegex(ValueError, "missing link")):
                evidence.collect(["fixture"], {}, {"mode": "plain", "listed_tests": PLAIN_TESTS})

    def test_an_older_binary_cannot_omit_shared_dht_even_if_every_listed_test_passes(self):
        contracts = [row for row in CONTRACTS if row != b"ITO_LINK shared_dht=passed"]
        result = subprocess.CompletedProcess([], 0, b"\n".join(ROWS + FAULTS + [LIMIT] + LINKS + contracts))
        count = 1 + len(FAULTS) + len(LINKS) + len(contracts)
        report = {"mode": "plain", "listed_tests": count}
        with (patch.object(subprocess, "run", return_value=result), patch("builtins.print"),
              self.assertRaisesRegex(ValueError, "^missing link evidence: shared_dht$")):
            evidence.collect(["fixture"], {}, report)
        self.assertNotIn("verified_tests", report)

    def test_every_listed_test_needs_evidence_from_the_current_namespace(self):
        for mode, output, count in (("netem", ROWS, 1), ("plain", PLAIN, PLAIN_TESTS)):
            result = subprocess.CompletedProcess([], 0, b"\n".join(output))
            with patch.object(subprocess, "run", return_value=result):
                for listed in (None, count - 1, count + 1):
                    with self.subTest(mode=mode, listed=listed), self.assertRaisesRegex(ValueError, "count"):
                        evidence.collect(["fixture"], {}, {"mode": mode, "listed_tests": listed})

    def test_failure_exposes_only_known_source_locations(self):
        self.assertEqual(evidence.locations(b"panicked at wan/managed.rs:12:1:"), " at managed.rs:12")
        self.assertEqual(evidence.locations(b"panicked at managed/upload.rs:23:1:"), " at upload.rs:23")
        self.assertEqual(evidence.locations(b"panicked at managed/limits.rs:87:1:"), " at limits.rs:87")
        self.assertEqual(evidence.locations(b"panicked at managed/local_edits.rs:80:9:"), " at local_edits.rs:80")
        self.assertEqual(evidence.locations(b"panicked at listening/capacity.rs:42:3:"), " at capacity.rs:42")
        self.assertEqual(evidence.locations(b"panicked at wan/discovery/shared.rs:30:1:"), " at shared.rs:30")
        self.assertEqual(evidence.locations(b"panicked at wan/discovery/announcement.rs:80:1:"),
                         " at announcement.rs:80")
        self.assertEqual(evidence.locations(b"panicked at wan/discovery/v2.rs:70:1:"), " at v2.rs:70")
        listeners = b"\n".join([
            b"panicked at wan/managed/listening/slots.rs:121:21:",
            b"panicked at wan/tracker_ipv6/outbound.rs:47:9:",
            b"panicked at wan/tracker_ipv6/outbound.rs:48:1: private",
        ])
        self.assertEqual(evidence.locations(listeners), " at slots.rs:121, outbound.rs:47")
        raw = b"\n".join([
            b"thread 'secret' panicked at /home/name/tests/contracts/libtorrent_peer/wan/profile.rs:53:9:",
            b"panicked at passkey.rs:2:10:", b"panicked at tracker.rs:0:1:",
            b"panicked at crash.rs:818181:1:", b"panicked at wan.rs:30:1: http://private",
            b"panicked at /private/wan.rs:12:1:",
        ])
        with (patch.object(subprocess, "run", return_value=subprocess.CompletedProcess([], 1, raw)),
              self.assertRaisesRegex(ValueError, r"^isolated WAN contract failed at profile\.rs:53, wan\.rs:12$")):
            evidence.collect(["fixture"], {}, {})
        self.assertEqual(evidence.locations(raw.splitlines()[1]), "")

    def test_plain_report_keeps_ordered_resume_sessions_through_the_failing_event(self):
        traces = [b"..ITO_WIRE request=6 reply=6 cancel=6 request=6 reply=6",
                  b"test wan::managed ... ITO_WIRE request=4 reply=4"]
        expected = [[{"event": name, "piece": 6} for name in ("request", "reply", "cancel", "request", "reply")],
                    [{"event": "request", "piece": 4}, {"event": "reply", "piece": 4}]]
        for status in ("passed", "failed", "timeout"):
            raw = b"\n".join([b"tracker http://private/passkey", *traces])
            if status == "passed":
                raw += b"\n" + b"\n".join(PLAIN)
            else:
                # The out-of-range request must survive the peer's panic.
                raw += b" request=4294967295\nthread 'secret' panicked at wire.rs:12:1:\n"
            path = self.directory / "plain.json"
            with self.subTest(status=status), patch.object(subprocess, "run") as run, patch("builtins.print") as log:
                if status == "timeout":
                    run.side_effect = subprocess.TimeoutExpired([], 180, output=raw + b"ITO_WIRE request=")
                    outcome = self.assertRaisesRegex(ValueError, "exceeded 180 seconds")
                else:
                    run.return_value = subprocess.CompletedProcess([], int(status == "failed"), raw)
                    outcome = nullcontext() if status == "passed" else self.assertRaisesRegex(ValueError, "wire.rs:12")
                with outcome, evidence.record(path, mode="plain", listed_tests=PLAIN_TESTS) as report:
                    evidence.collect(["fixture"], {}, report)
                contents = path.read_text()
                report = json.loads(contents)
                self.assertEqual(report["status"], "passed" if status == "passed" else "failed")
                last = [] if status == "passed" else [{"event": "request", "piece": 2**32 - 1}]
                self.assertEqual(report["resume_traces"], [expected[0], expected[1] + last])
                for value in ("http://", "passkey", "secret", "ITO_WIRE"):
                    self.assertNotIn(value, contents + str(log.call_args_list))

    def test_wire_trace_accepts_only_bounded_plain_sessions_with_known_events(self):
        full = b"ITO_WIRE" + b" cancel=0" * 512
        data = b"\n".join([b"ITO_WIRE"] * 15 + [full])
        traces = []
        evidence.samples(data, [], traces)
        self.assertEqual(traces, [[]] * 15 + [[{"event": "cancel", "piece": 0}] * 512])
        with self.assertRaisesRegex(ValueError, "wire"):
            evidence.samples(b"ITO_WIRE request=0", [])
        for invalid in (b"secret ITO_WIRE reply=2", b"ITO_WIRE request=1 token=secret",
                        b"ITO_WIRE cancel=-1", b"ITO_WIRE request=4294967296", b"ITO_WIRE request=",
                        b"ITO_WIRE upload=3", full + b" request=1", data + b"\nITO_WIRE"):
            with self.subTest(line=invalid), self.assertRaisesRegex(ValueError, "wire"):
                evidence.samples(invalid, [], [])

    def test_success_failure_and_timeout_keep_only_whitelisted_rows(self):
        raw = b"\n".join([b"tracker http://11.0.0.1/passkey?peer_id=test", *ROWS])
        for status in ("success", "failed", "timeout"):
            with (self.subTest(status=status),
                  patch.object(subprocess, "run") as run,
                  patch("builtins.print") as log):
                if status == "timeout":
                    run.side_effect = subprocess.TimeoutExpired([], 180, output=raw + b"\nITO_WAN")
                else:
                    run.return_value = subprocess.CompletedProcess([], int(status == "failed"), raw)
                path = self.directory / f"{status}.json"
                try:
                    with evidence.record(path, stage="contract", mode="netem", listed_tests=1) as report:
                        evidence.collect(["fixture"], {}, report)
                except ValueError:
                    self.assertNotEqual(status, "success")
                contents = path.read_text()
                report = json.loads(contents)
                self.assertEqual(report["status"], "passed" if status == "success" else "failed")
                self.assertEqual(len(report["samples"]), 5)
                self.assertEqual(run.call_args.kwargs["umask"], 0o077)
                self.assertIs(run.call_args.kwargs["stderr"], subprocess.STDOUT)
                for value in ("11.0.0.1", "http://", "passkey", "peer_id"):
                    self.assertNotIn(value, contents + str(log.call_args_list))

    def test_only_the_plain_link_attests_each_controlled_connection_once(self):
        markers = LINKS + CONTRACTS
        for omitted in markers:
            with self.assertRaisesRegex(ValueError, "missing link"):
                evidence.links(b"\n".join(row for row in markers if row != omitted), True)
        for extra in (*markers, b"ITO_LINK extra=passed", LINKS[0] + b" address=private"):
            with self.assertRaisesRegex(ValueError, "link evidence"):
                evidence.links(b"\n".join([*markers, extra]), True)
        with self.assertRaisesRegex(ValueError, "link evidence"):
            evidence.links(b"\n".join(markers), False)

    def test_missing_current_evidence_cannot_be_satisfied_by_the_previous_run(self):
        with (patch.object(wan, "ROOT", self.directory),
              patch.object(evidence, "ROOT", self.directory),
              patch.object(wan.sys, "platform", "linux"),
              patch.object(wan, "docker_address"),
              patch.object(wan.dht_check, "exercise"),
              patch.object(wan.wan_tls, "exercise", return_value={"cases": 6}),
              patch.object(wan.wan_lan, "exercise", return_value={"local_discovery": "passed"}),
              patch.object(wan, "binaries", return_value=(Path("contract"), Path("dht"), Path("lan"))),
              patch.object(wan, "verify_target"),
              patch.object(wan, "capture", return_value="isolated_wan: test\n" * PLAIN_TESTS),
              patch.object(subprocess, "run") as run,
              patch("builtins.print"),
              patch.dict(os.environ, ImageVersion="http://11.0.0.1")):
            run.return_value = subprocess.CompletedProcess([], 0, b"\n".join(PLAIN))
            wan.check(False, True)
            run.return_value = subprocess.CompletedProcess([], 0, b"")
            with self.assertRaisesRegex(ValueError, "missing WAN phases"):
                wan.check(False, True)
        modes = list(self.directory.glob("target/ci/wan/debug/run-*/plain.json"))
        self.assertEqual(len(modes), 2)
        self.assertEqual({json.loads(path.read_text())["status"] for path in modes},
                         {"passed", "failed"})
        for mode in modes:
            details = json.loads(mode.read_text())
            if details["status"] == "passed":
                self.assertTrue(details["drop_first_udp_connect"])
                self.assertEqual(details["inbound"], {"tcp": "passed", "utp": "passed", "discovery": "passed"})
                self.assertEqual(details["verified_tests"], PLAIN_TESTS)
                self.assertEqual(details["contracts"], {name: "passed" for name in evidence.CONTRACTS})
            else:
                self.assertNotIn("drop_first_udp_connect", details)
            metadata = json.loads(mode.with_name("run.json").read_text())
            self.assertEqual(metadata["status"], json.loads(mode.read_text())["status"])
            self.assertIsNone(metadata["runner_image"])
            self.assertEqual(metadata["command"], "./tools/check.sh network wan --unshaped")
