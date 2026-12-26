"""No native process may consume inputs from a different probe or build."""

import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import call, patch

import network
from sources import BRIDGE, ROOT


class NetworkTests(unittest.TestCase):
    def test_the_check_entry_refuses_external_targets_before_loading_native_tools(self):
        entry = ([sys.executable, "-B", ROOT / "tools/check.py"] if sys.platform == "win32"
                 else [ROOT / "tools/check.sh"])
        with tempfile.TemporaryDirectory() as directory:
            for args in ([], ["public"], ["discovery", "extra"], ["../capacity"],
                         ["discovery", "--sanitizer", "other"], ["throughput", "host"],
                         ["capacity", "--source-quota", "uncapped"],
                         ["playback", "--source-quota", "uncapped"],
                         ["playback", "--hot-v1", "run", "--rounds", "1"],
                         ["playback", "--prior-mib", "64"],
                         ["playback", "--hot-v1", "prepare", "--prior-mib", "64"],
                         ["playback", "--hot-v1", "run", "--prior-mib", "-1"],
                         ["playback", "--rounds", "0"], ["playback", "--rounds", "101"],
                         ["throughput", "--source-quota", "unbounded"],
                         ["throughput", "--pressure", "bare"],
                         ["throughput", "--reuse-slots"],
                         ["throughput", "--seeding"],
                         ["throughput", "--seeding", "hot"],
                         ["throughput", "--seed", "paired"],
                         ["throughput", "--seeding", "paired", "--reuse-slots"],
                         ["throughput", "--seeding", "bare", "--pressure", "owner"],
                         ["throughput", "--seeding", "managed", "--source-quota", "uncapped"],
                         ["capacity", "--seeding", "paired"],
                         ["playback", "--seeding", "managed"],
                         ["capacity", "--pressure", "owner"],
                         ["contention", "--upload-hits", "--verification"],
                         ["mixed"], ["mixed", "playback"], ["mixed", "control", "owner"],
                         ["mixed", "download", "pump"], ["mixed", "playback", "external"],
                         ["mixed", "duplex", "pump", "--rounds", "2"],
                         ["throughput", "--upload-hits"], ["contention", "--verify"],
                         ["throughput", "--verification"],
                         ["throughput", "--pressure", "pump", "--source-quota", "uncapped"],
                         ["throughput", "--source", "uncapped"]):
                result = subprocess.run([*entry, "network", *args],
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

    def test_contention_runs_only_the_requested_in_memory_disk_diagnostic(self):
        for options in ([], ["--verification"], ["--upload-hits"]):
            with (self.subTest(options=options),
                  patch.object(sys, "argv", ["network", "contention", *options]),
                  patch.object(network, "measure") as peers,
                  patch("contention.check") as disk):
                network.check()
                peers.assert_not_called()
                disk.assert_called_once_with(verification="--verification" in options,
                                             upload_hits="--upload-hits" in options)

    def test_mixed_builds_the_contention_host_and_the_throughput_peer_once(self):
        for workload in ("duplex", "playback"):
            for service in ("owner", "pump", "wait"):
                with (self.subTest(workload=workload, service=service),
                      patch.object(sys, "argv", ["network", "mixed", workload, service]),
                      patch.object(network, "build_benchmark") as build,
                      patch.object(network, "run") as run):
                    network.check()
                    build.assert_called_once_with("contention", Path("probe/throughput/probe_throughput"))
                    run.assert_called_once_with(sys.executable, "-B", "-m",
                                                "bench.network.contention.mixed", workload, service)

    def test_only_throughput_selects_a_source_quota(self):
        for mode in (None, "uncapped", "upload-only", "bidirectional"):
            options = ["--source-quota", mode] if mode else []
            with (self.subTest(mode=mode),
                  patch.object(sys, "argv", ["network", "throughput", *options]),
                  patch.object(network, "measure") as measure):
                network.check()
                measure.assert_called_once_with("throughput", mode or "uncapped")

    def test_pressure_runs_one_requested_host_mode_without_the_encrypted_suite(self):
        for mode in ("owner", "pump"):
            with (self.subTest(mode=mode),
                  patch.object(sys, "argv", ["network", "throughput", "--pressure", mode]),
                  patch.object(network, "measure") as measure):
                network.check()
                measure.assert_called_once_with("throughput", pressure=mode, reuse_slots=False)
                measure.reset_mock()
                sys.argv.append("--reuse-slots")
                network.check()
                measure.assert_called_once_with("throughput", pressure=mode, reuse_slots=True)

    def test_only_the_hot_run_builds_the_playback_peer_and_starts_measurement(self):
        for step in ("preflight", "prepare", "run"):
            with (self.subTest(step=step),
                  patch.object(sys, "argv", ["network", "playback", "--hot-v1", step]),
                  patch.object(network, "build_benchmark") as build,
                  patch.object(network, "run") as run):
                network.check()
                if step == "preflight":
                    build.assert_not_called()
                else:
                    build.assert_called_once_with("playback", Path("probe/playback/probe_playback"))
                command = (sys.executable, "-B", "-m", "bench.network.playback.hot")
                steps = ["admit", "run"] if step == "run" else [step]
                self.assertEqual(run.call_args_list, [call(*command, s) for s in steps])

    def test_a_prior_charge_reaches_both_admission_and_the_playback_supervisor(self):
        with (patch.object(sys, "argv", ["network", "playback", "--hot-v1", "run", "--prior-mib", "64"]),
              patch.object(network, "build_benchmark"), patch.object(network, "run") as run):
            network.check()
            self.assertEqual([c.args[-2:] for c in run.call_args_list], [("admit", "64"), ("run", "64")])

    def test_seeding_selects_only_the_requested_senders_without_a_source_quota(self):
        for mode in ("paired", "bare", "managed", "receivers"):
            with (self.subTest(mode=mode),
                  patch.object(sys, "argv", ["network", "throughput", "--seeding", mode]),
                  patch.object(network, "measure") as measure):
                network.check()
                measure.assert_called_once_with("throughput", seeding=mode)

    def test_measurement_uses_the_audited_archives_and_isolated_executables(self):
        for host in ("win32", "linux"):
            with self.subTest(host=host), patch.object(sys, "platform", host):
                self.check_measurements(host)

    def check_measurements(self, host):
        with tempfile.TemporaryDirectory() as directory:
            build = Path(directory).resolve()
            bundle = build / "libito_lt_sys-012abc.rlib"
            bundle.touch()
            bridge = dict(reason="compiler-artifact", target=dict(kind=["lib"], name="ito_lt_sys"),
                          features=["native"], filenames=[str(bundle)])
            suffix = ".exe" if host == "win32" else ""
            evidence = ("--bridge-bundle", str(bundle)) if host == "win32" else ()
            for name, relative in network.PEERS.items():
                fixture = build / relative.with_suffix(suffix)
                fixture.parent.mkdir(parents=True, exist_ok=True)
                fixture.touch()
                binary = build / (name + suffix)
                with (self.subTest(experiment=name),
                      patch.dict(os.environ, ITO_LT_BUILD="/other", ITO_LT_SEED="/wrong",
                                 CARGO_BUILD_JOBS="2"),
                      patch.object(network, "prepare", return_value=host) as prepare,
                      patch.object(network, "run") as run,
                      patch.object(network, "capture", return_value=json.dumps(bridge)) as cargo,
                      patch.object(network, "contract_artifacts",
                                   return_value=(binary, build)) as artifacts,
                      patch.object(network, "audit") as audit):
                    quota = "upload-only" if name == "throughput" else None
                    network.measure(name, quota)
                    prepare.assert_called_once_with(release=True, sanitizer="")
                    artifacts.assert_called_once_with([bridge], "network_" + name, kind="bench")
                    self.assertIn("--offline", cargo.call_args.args)
                    self.assertIn("--locked", cargo.call_args.args)
                    self.assertIn("--no-run", cargo.call_args.args)
                    audit.assert_called_once_with(build, "", [bridge])
                    run.assert_any_call("cmake", "--build", str(build), "--target", relative.name,
                                        "--parallel", "2")
                    self.assertEqual(os.environ["ITO_LT_BENCH"], str(binary))
                    self.assertEqual(os.environ["ITO_LT_SEED"], str(fixture))
                    self.assertEqual(os.environ["ITO_LT_BUILD"], str(build))
                    if name == "throughput":
                        peer, measured, verification, script = run.call_args_list[-4:]
                        self.assertEqual(verification.args, (str(binary), "verify-reuse"))
                    else:
                        peer, measured, script = run.call_args_list[-3:]
                    linkage = (sys.executable, "-B", "tools/native/linkage.py")
                    self.assertEqual(peer.args, (*linkage, "--peer", str(fixture)))
                    self.assertEqual(measured.args, (*linkage, "--benchmark", *evidence, str(binary)))
                    options = ("--source-quota", quota) if quota else ()
                    self.assertEqual(script.args[2:], (str(ROOT / "bench/network" / name / "check.py"),
                                                       *options))
                    if name == "throughput":
                        setup = run.call_args_list[:-1]
                        run.reset_mock()
                        network.measure(name, pressure="owner")
                        self.assertEqual(run.call_args.args[2:],
                                         ("-m", "bench.network.throughput.pressure", "owner"))
                        self.assertFalse(any("check.py" in str(c.args) for c in run.call_args_list))
                        seeding = ROOT / "bench/network/throughput/seeding.py"
                        for mode in ("paired", "bare", "managed", "receivers"):
                            with self.subTest(seeding=mode):
                                run.reset_mock()
                                audit.reset_mock()
                                network.measure(name, seeding=mode)
                                audit.assert_called_once_with(build, "", [bridge])
                                self.assertEqual(run.call_args_list[:-1], setup)
                                self.assertEqual(run.call_args.args,
                                                 (sys.executable, "-B", str(seeding), mode))
