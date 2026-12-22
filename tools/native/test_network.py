"""No native process may consume inputs from a different probe or build."""

import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import network
from sources import BRIDGE, ROOT


class NetworkTests(unittest.TestCase):
    def test_the_check_entry_refuses_external_targets_before_loading_native_tools(self):
        with tempfile.TemporaryDirectory() as directory:
            for args in ([], ["public"], ["discovery", "extra"], ["../capacity"],
                         ["discovery", "--sanitizer", "other"], ["throughput", "host"],
                         ["capacity", "--source-quota", "uncapped"],
                         ["playback", "--source-quota", "uncapped"],
                         ["playback", "--rounds", "0"], ["playback", "--rounds", "101"],
                         ["throughput", "--source-quota", "unbounded"],
                         ["throughput", "--source", "uncapped"]):
                result = subprocess.run([ROOT / "tools/check.sh", "network", *args],
                                        cwd=directory, capture_output=True, timeout=5)
                self.assertEqual(result.returncode, 2)
                self.assertIn(b"usage:", result.stderr)

    def test_only_the_separate_discovery_build_receives_the_selected_sanitizer(self):
        for options in ([], ["--sanitizer", "address"], ["--sanitizer", "undefined"]):
            with (self.subTest(options=options),
                  patch.object(sys, "argv", ["network", "discovery", *options]),
                  patch.object(network, "measure") as managed,
                  patch.object(network, "run") as run):
                network.check()
                managed.assert_not_called()
                script = ROOT / BRIDGE / "probe/discovery/check.py"
                run.assert_called_once_with(sys.executable, "-B", str(script), *options)

    def test_only_throughput_selects_a_source_quota(self):
        for mode in (None, "uncapped", "upload-only", "bidirectional"):
            options = ["--source-quota", mode] if mode else []
            with (self.subTest(mode=mode),
                  patch.object(sys, "argv", ["network", "throughput", *options]),
                  patch.object(network, "measure") as measure):
                network.check()
                measure.assert_called_once_with("throughput", mode or "uncapped")

    def test_measurement_uses_the_audited_archives_and_isolated_executables(self):
        with tempfile.TemporaryDirectory() as directory:
            build = Path(directory).resolve()
            for name, relative in network.PEERS.items():
                fixture = build / relative
                fixture.parent.mkdir(parents=True, exist_ok=True)
                fixture.touch()
                binary = build / name
                with (self.subTest(experiment=name),
                      patch.dict(os.environ, ITO_LT_BUILD="/other", ITO_LT_SEED="/wrong",
                                 CARGO_BUILD_JOBS="2"),
                      patch.object(network, "prepare", return_value="host") as prepare,
                      patch.object(network, "run") as run,
                      patch.object(network, "capture", return_value="{}") as cargo,
                      patch.object(network, "contract_artifacts",
                                   return_value=(binary, build)) as artifacts,
                      patch.object(network, "audit") as audit):
                    quota = "upload-only" if name == "throughput" else None
                    network.measure(name, quota)
                    prepare.assert_called_once_with(release=True, sanitizer="")
                    artifacts.assert_called_once_with([{}], "network_" + name, kind="bench")
                    self.assertIn("--offline", cargo.call_args.args)
                    self.assertIn("--locked", cargo.call_args.args)
                    self.assertIn("--no-run", cargo.call_args.args)
                    audit.assert_called_once_with(build, "", [{}])
                    self.assertEqual(os.environ["ITO_LT_BENCH"], str(binary))
                    self.assertEqual(os.environ["ITO_LT_SEED"], str(fixture))
                    self.assertEqual(os.environ["ITO_LT_BUILD"], str(build))
                    peer, measured, script = run.call_args_list[-3:]
                    self.assertEqual(peer.args[-2:], ("--peer", str(fixture)))
                    self.assertEqual(measured.args[-2:], ("--benchmark", str(binary)))
                    options = ("--source-quota", quota) if quota else ()
                    self.assertEqual(script.args[2:], (str(ROOT / "bench/network" / name / "check.py"),
                                                       *options))
