"""Replay the WAN scheduler and inventory filters without a VM or a live host."""

import argparse
from contextlib import contextmanager, nullcontext
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))

from bench.baseline import budget, manifest, report, rounds, series
from bench.network.wan import bundle, host, provenance, run, session, summary
from bench.network.wan.scenario import GIB, MIB, Request

REVISION = "ab" * 20
IMAGE = "ef" * 32
JOB = Request(REVISION, "rate", "managed", MIB, 4, False)


def build():
    entry = dict(provenance=True, sha256=IMAGE, libraries=["libc.so.6"])
    tools = ("rustc", "cargo", "gcc", "cmake", "iproute2")
    return dict(commit=REVISION, profile="release", features=["native"], clean=True,
                tools=dict.fromkeys(tools, "1"),
                cmake=dict.fromkeys(manifest.LINUX_CONFIG, "Release"), source_lock=IMAGE,
                overlays={"PeerRead.cmake": IMAGE}, programs=dict.fromkeys(bundle.PROGRAMS, entry),
                native_licenses=dict.fromkeys(("boost", "libtorrent", "try_signal"), IMAGE),
                packages=[dict(name="ito", version="1.0", license="Apache-2.0")])


def participant(image, revision, scenario, mode, width, peers, smoke, playback="", **kwargs):
    return dict(binary_digest=provenance.binary_digests(build()), smoke=int(smoke),
                goodput_bytes_per_second=100 if mode == "ceiling" else 70, accepted_bytes=GIB, cpu_ns=10**9,
                source_cpu_ns=10**9, disk_writes=2*GIB, logical_writes=GIB, peak_rss_bytes=MIB)


def machine():
    return dict(model="Mac17,8", chip="Apple M5 Pro", ram=24 << 30, system="27.3.1",
                build="26C91", purge_authorized=True,
                volume=dict(filesystem="apfs", case_sensitive=False, quota_bytes=200 << 30),
                updates=dict(AutomaticDownload=0, AutomaticallyInstallMacOSUpdates=0,
                             ConfigDataInstall=1, CriticalUpdateInstall=1))


def args():
    parser = argparse.ArgumentParser()
    run.add_parser(parser.add_subparsers())
    return parser.parse_args(["wan", "--image", IMAGE, "--revision", REVISION, "--series", "bounded",
                              "--scenario", "rate", "--peers", "4"])


@contextmanager
def reference(inspection=True):
    with tempfile.TemporaryDirectory() as tmp, patch.object(host, "SERIES", Path(tmp)), \
         patch.object(host.preflight, "VOLUME", Path(tmp)), \
         patch.object(host.preflight, "machine", return_value=machine()), \
         patch.object(host.preflight, "inspect", return_value={"valid": inspection}), \
         patch.object(host.rusage, "device_written", side_effect=range(1, 1000)), \
         patch.object(series, "awake", return_value=nullcontext(10)), \
         patch.object(series, "watch_writes", return_value=nullcontext()):
        yield Path(tmp) / "linux-vm" / "bounded"


def controls(smoke=False, plain=1000):
    return {"plain": {"goodput_bytes_per_second": plain, "smoke": 1},
            "ceiling": {"goodput_bytes_per_second": 800, "smoke": int(smoke)}}


class Session(unittest.TestCase):
    def test_pinned_linux_inventory_refuses_unapproved_flags_or_tools(self):
        self.assertEqual(provenance.validate(build(), REVISION), build())
        for key, bad in (("clean", False), ("profile", "debug"), ("commit", "x" * 40),
                         ("programs", {"network_throughput": {}}), ("cmake", {}),
                         ("tools", dict(build()["tools"], host="forbidden"))):
            with self.assertRaises(ValueError):
                provenance.validate(dict(build(), **{key: bad}), REVISION)

    def test_shaping_is_not_a_speed_threshold_but_insufficient_source_supply_is_detected(self):
        level = dict(accepted_bytes=GIB, peak_rss_bytes=MIB, logical_writes=GIB, source_cpu_ns=1,
                     cpu_ns=1, disk_writes=GIB, smoke=0)
        pair = dict(bare=dict(level, goodput_bytes_per_second=800),
                    managed=dict(level, goodput_bytes_per_second=50))
        summary_data = summary.summarize([pair] * 5, controls(), False)
        self.assertEqual(summary_data["decision"], "observed")
        self.assertEqual(summary_data["baseline"]["goodput"]["decision"], "observed")
        self.assertEqual(summary.summarize([pair] * 5, controls(plain=999), False)["decision"], "source_limited")
        self.assertEqual(summary_data["network_fraction"], 1)

    def test_noise_in_secondary_metrics_extends_the_whole_pair(self):
        rows = []
        for peak in (10, 20, 30, 40, 50):
            row = {mode: participant(IMAGE, REVISION, "rate", mode, MIB, 4, False)
                   for mode in ("bare", "managed")}
            row["managed"]["peak_rss_bytes"] = peak
            rows.append(row)
        result = summary.summarize(rows, controls(), False)
        self.assertEqual(result["decision"], "extend")
        self.assertEqual(result["baseline"]["goodput"]["decision"], "observed")
        self.assertEqual(result["baseline"]["rss"]["decision"], "extend")

    def test_one_retry_replaces_both_paths_and_preserves_group_order(self):
        def attempt(*values, **kwargs):
            if trial.call_count == 4:
                raise OSError()
            return participant(*values, **kwargs)

        with reference() as folder, patch.object(session.check, "execute", side_effect=attempt) as trial:
            state = host.Session(JOB, "bounded", build(), run.command(args()))
            self.assertLess(state.writes.planned, budget.SESSION_MAX)
            clients = session.Participants(IMAGE, build(), state)
            result = session.execute(clients, None)
            report.numeric(result, summary.FIELDS)
            self.assertEqual(result["decision"], "observed")
            self.assertEqual(result["paths"]["managed"]["write_amplification"]["median"], 2)
            self.assertEqual(result["baseline"]["goodput"]["decision"], "observed")
            trial_rows = (state.output.root / "samples.jsonl").read_text().splitlines()
            self.assertEqual(len(trial_rows), 7)
            self.assertIn(state.group + "-link", json.loads(trial_rows[0]))
            attempts = [json.loads(line)[state.group] for line in trial_rows[1:]]
            self.assertEqual(attempts[0]["result"], "process")
            self.assertEqual(attempts[0]["round"], attempts[-1]["round"])
            self.assertEqual(attempts[0]["observations"].keys(), {"managed"})
            self.assertEqual(attempts[-1]["observations"].keys(), {"bare", "managed"})
            self.assertEqual(series.previous(folder, machine(), build()["tools"])[0], state.writes.actual)
            self.assertEqual(json.loads((state.output.root / "summary.json").read_text()),
                             {"result": "complete", "groups": {state.group: result}})

    def test_smokes_record_failed_host_gates_and_never_enter_a_full_comparison(self):
        with self.assertRaises(ValueError):
            host.planned(JOB._replace(scenario="plain"))
        options = args()
        options.smoke = True
        options.dedicated = True
        with reference(False) as folder, patch.object(session.check, "execute", side_effect=participant):
            current = JOB._replace(smoke=True)
            state = host.Session(current, "bounded", build(), run.command(options), development=False)
            result = session.execute(session.Participants(IMAGE, build(), state), None)
            self.assertEqual(result["decision"], "diagnostic")
            self.assertNotIn("baseline", result)
            self.assertIn("--smoke", state.manifest["commands"][0])
            self.assertIn("--dedicated", state.manifest["commands"][0])
            self.assertFalse(state.manifest["development"])
            host.preflight.machine.assert_called_once_with(diagnostic=True)
            ledger = (state.output.root / "checks.jsonl").read_text().splitlines()
            self.assertFalse(json.loads(ledger[-1])[state.group]["after"]["valid"])
            self.assertEqual(series.previous(folder, machine(), build()["tools"])[0], state.writes.actual)
            raw = (state.output.root / "samples.jsonl").read_text().splitlines()
            pair = json.loads(raw[-1])[state.group]["observations"]
            with self.assertRaises(ValueError):
                summary.summarize([pair] * 5, controls(), False)

    def test_an_abandoned_manifest_is_charged_and_pins_both_build_and_machine(self):
        with reference() as folder:
            state = host.Session(JOB, "bounded", build(), run.command(args()))
            state.observe()
            state.save()
            self.assertEqual(series.previous(folder, machine(), build()["tools"])[0], 1)
            changed = dict(build(), tools=dict(build()["tools"], gcc="new"))
            with self.assertRaises(ValueError):
                host.Session(JOB, "bounded", changed, run.command(args()))
            host.preflight.machine.return_value = dict(machine(), chip="Apple M6")
            with self.assertRaises(ValueError):
                host.Session(JOB, "bounded", build(), run.command(args()))
            self.assertEqual(len(list(folder.glob("*/manifest.json"))), 1)

    def test_entry_reuses_the_baseline_lock_and_archives_a_diagnostic_without_its_path(self):
        options = args()
        options.smoke = True
        with reference(False) as folder, tempfile.TemporaryDirectory() as tmp, \
             patch.dict(os.environ, {"CI": ""}), patch.object(sys, "platform", "darwin"), \
             patch.object(os, "getuid", return_value=501), patch("builtins.print"), \
             patch.object(session.check, "execute", side_effect=participant), \
             patch.object(provenance, "inspect", return_value=build()) as inspect:
            options.archive = Path(tmp)
            with series.exclusive(host.SERIES), self.assertRaises(BlockingIOError):
                run.execute(options)
            inspect.assert_not_called()
            run.execute(options)
            self.assertEqual(len(list(options.archive.glob("*.tar.gz"))), 1)
            saved, = folder.glob("*/manifest.json")
            data = json.loads(saved.read_text())
            report.validate(data)
            self.assertNotIn(tmp, saved.read_text())
            self.assertIn("--smoke", data["commands"][0])
            self.assertEqual(json.loads(saved.with_name("summary.json").read_text())["result"], "diagnostic")

    def test_device_guard_aborts_before_claiming_success_and_publishes_the_final_delta(self):
        with reference() as folder, patch.object(session.check, "execute", side_effect=budget.Exhausted):
            state = host.Session(JOB, "bounded", build(), run.command(args()))
            with self.assertRaises(budget.Exhausted):
                session.execute(session.Participants(IMAGE, build(), state), None)
            self.assertGreater(state.writes.actual, 0)
            self.assertEqual(series.previous(folder, machine(), build()["tools"])[0], state.writes.actual)
            summary_file = state.output.root / "summary.json"
            self.assertEqual(json.loads(summary_file.read_text()), {"result": "budget", "groups": {}})

    def test_a_mismatched_binary_cannot_attest_a_run(self):
        with reference(), patch.object(session.check, "execute", return_value={"binary_digest": []}):
            state = host.Session(JOB, "bounded", build(), run.command(args()))
            with self.assertRaises(rounds.TrialFailure):
                session.Participants(IMAGE, build(), state).measure("bare")
