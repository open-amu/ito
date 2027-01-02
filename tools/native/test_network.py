"""No native process may consume inputs from a different probe or build."""

import io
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
    def test_seed_session_rejects_external_hosts_and_requires_a_release_probe(self):
        for mode in ("isolation", "paired"):
            with (patch.object(sys, "platform", "linux"),
                  patch.object(sys, "argv", ["network", "seed-session", mode]),
                  patch.object(network, "seed_session", create=True) as run):
                network.check()
                run.assert_called_once_with(mode)
        for platform, options in (("linux", []), ("linux", ["isolation", "host"]),
                                  ("win32", ["paired"])):
            with (patch.object(sys, "platform", platform),
                  patch.object(sys, "argv", ["network", "seed-session", *options]),
                  patch.object(network, "seed_session", create=True) as run,
                  patch.object(sys, "stderr", io.StringIO()), self.assertRaises(SystemExit)):
                network.check()
            run.assert_not_called()

    def test_seed_measurement_uses_only_the_audited_native_probe(self):
        with (tempfile.TemporaryDirectory() as folder, patch.object(network, "ROOT", Path(folder)),
              patch("contention.build_probe", return_value=Path("experiment")) as build,
              patch.object(network, "run") as run):
            (network.ROOT / "limits").mkdir()
            (network.ROOT / "limits/bt_session_slots.inc").write_text("8\n", encoding="ascii")
            network.seed_session("paired")
        build.assert_called_once_with(Path("seeding/probe_seed_session"))
        self.assertEqual(run.call_args_list, [
            call(sys.executable, "-B", "-m", "unittest", "discover", "-s", "bench/network/seed_session"),
            call(sys.executable, "-B", "-m", "bench.network.seed_session.trial", "experiment", "paired"),
        ])

    def test_a_different_download_capacity_refuses_only_paired_trials_before_the_build(self):
        with (tempfile.TemporaryDirectory() as folder, patch.object(network, "ROOT", Path(folder)),
              patch("contention.build_probe", return_value=Path("experiment")) as build,
              patch.object(network, "run") as run):
            (network.ROOT / "limits").mkdir()
            for slots in ("7", "9"):
                (network.ROOT / "limits/bt_session_slots.inc").write_text(slots, encoding="ascii")
                with self.subTest(slots=slots), self.assertRaisesRegex(ValueError, "eight download slots"):
                    network.seed_session("paired")
            run.assert_not_called()
            build.assert_not_called()
            network.seed_session("isolation")
            build.assert_called_once_with(Path("seeding/probe_seed_session"))
            run.assert_called_with(sys.executable, "-B", "-m", "bench.network.seed_session.trial",
                                   "experiment", "isolation")

    def test_profile_capacity_uses_the_audited_candidate_and_an_isolated_download(self):
        for mode, platform in (("idle", "darwin"), ("download", "linux"), ("playback", "linux"),
                               ("shares", "linux"), ("connections", "linux"),
                               ("pieces", "linux"), ("pieces-control", "linux")):
            with (patch.object(sys, "platform", platform), patch.object(sys, "argv", [
                    "network", "capacity", "--profile", mode]),
                  patch.object(network, "build_benchmark", return_value=Path("capacity")) as build,
                  patch.object(network, "run") as run):
                network.check()
                build.assert_called_once_with("capacity", network.PEERS["capacity"])
                run.assert_called_once_with(sys.executable, "-B", str(Path("capacity/lifecycle.py")), mode)
        for mode, platform in (("download", "darwin"), ("playback", "darwin"), ("idle", "linux"),
                               ("shares", "darwin"), ("connections", "darwin"),
                               ("pieces", "darwin"), ("pieces-control", "darwin")):
            with (patch.object(sys, "platform", platform), patch.object(sys, "argv", [
                    "network", "capacity", "--profile", mode]),
                  patch.object(network, "build_benchmark") as build, patch.object(sys, "stderr", io.StringIO()),
                  self.assertRaises(SystemExit)):
                network.check()
            build.assert_not_called()

    def test_the_check_entry_refuses_external_targets_before_loading_native_tools(self):
        entry = ([sys.executable, "-B", ROOT / "tools/check.py"] if sys.platform == "win32"
                 else [ROOT / "tools/check.sh"])
        with tempfile.TemporaryDirectory() as directory:
            for args in ([], ["public"], ["discovery", "extra"], ["../capacity"],
                         ["discovery", "--sanitizer", "other"], ["throughput", "host"],
                         ["capacity", "--source-quota", "uncapped"],
                         ["capacity", "--profile", "playback", "host"],
                         ["capacity", "--profile", "shares", "host"],
                         ["capacity", "--profile", "connections", "host"],
                         ["capacity", "--profile", "pieces", "host"],
                         ["capacity", "--profile", "pieces-control", "host"],
                         ["playback", "--source-quota", "uncapped"],
                         ["playback", "--hot-v1", "run", "--rounds", "1"],
                         ["playback", "--cancels", "--rounds", "1"],
                         ["playback", "--cancels", "--hot-v1", "run"],
                         ["playback", "--cancels", "--prior-mib", "64"],
                         ["playback", "--cancels", "host"],
                         ["playback", "--prior-mib", "64"],
                         ["playback", "--hot-v1", "prepare", "--prior-mib", "64"],
                         ["playback", "--hot-v1", "run", "--prior-mib", "-1"],
                         ["playback", "--rounds", "0"], ["playback", "--rounds", "101"],
                         ["throughput", "--source-quota", "unbounded"],
                         ["throughput", "--pressure", "bare"],
                         ["throughput", "--reuse-slots"],
                         ["throughput", "--files", "4", "--file-mib", "1024"],
                         ["throughput", "--checkpoints", "--files", "4"],
                         ["throughput", "--checkpoints", "--file-mib", "7"],
                         ["throughput", "--checkpoints", "--files", "512", "--file-mib", "8"],
                         ["throughput", "--checkpoints", "--files", "3", "--file-mib", "1"],
                         ["throughput", "--checkpoints", "--reuse-slots"],
                         ["throughput", "--checkpoints", "--source-quota", "uncapped"],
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

    @patch.object(sys, "platform", "win32")
    def test_windows_refuses_unported_modes_before_build_transfer_or_file_creation(self):
        for args in (["capacity"], ["mixed", "duplex", "owner"], ["mixed", "playback", "wait"],
                     ["throughput", "--pressure", "owner"],
                     ["throughput", "--pressure", "pump", "--reuse-slots"],
                     ["throughput", "--seeding", "paired"], ["throughput", "--seeding", "bare"],
                     ["throughput", "--seeding", "managed"], ["throughput", "--seeding", "receivers"],
                     ["playback", "--cancels"],
                     ["playback", "--hot-v1", "preflight"], ["playback", "--hot-v1", "prepare"],
                     ["playback", "--hot-v1", "run", "--prior-mib", "64"]):
            with (self.subTest(args=args), patch.object(sys, "argv", ["network", *args]),
                  patch.object(sys, "stderr", new_callable=io.StringIO) as errors,
                  patch.object(network, "measure") as measure,
                  patch.object(network, "build_benchmark") as build,
                  patch.object(network, "run") as run,
                  patch.object(Path, "mkdir") as mkdir, patch.object(Path, "open") as opened):
                with self.assertRaises(SystemExit) as refusal:
                    network.check()
                self.assertEqual(refusal.exception.code, 2)
                self.assertIn("Windows", errors.getvalue())
                measure.assert_not_called()
                build.assert_not_called()
                run.assert_not_called()
                mkdir.assert_not_called()
                opened.assert_not_called()

    @patch.object(sys, "platform", "win32")
    def test_windows_keeps_the_regular_transfer_and_playback_diagnostics(self):
        for args, expected in ((["throughput"], call("throughput", "uncapped")),
                               (["playback"], call("playback", rounds=None)),
                               (["playback", "--rounds", "100"], call("playback", rounds=100))):
            with (self.subTest(args=args), patch.object(sys, "argv", ["network", *args]),
                  patch.object(network, "measure") as measure):
                network.check()
                self.assertEqual(measure.call_args_list, [expected])

    def test_checkpoint_transfer_only_builds_the_audited_pair_on_local_windows(self):
        for platform, ci, split in (("linux", "", []), ("win32", "true", []),
                                    ("linux", "", ["4", "1024"]), ("win32", "true", ["256", "7"]),
                                    ("win32", "", []), ("win32", "", ["4", "1024"]), ("win32", "", ["256", "7"])):
            args = ["--files", split[0], "--file-mib", split[1]] if split else []
            with (self.subTest(platform=platform, ci=ci, split=split), patch.dict(os.environ, CI=ci),
                  patch.object(sys, "platform", platform), patch.object(sys, "stderr", io.StringIO()),
                  patch.object(sys, "argv", ["network", "throughput", "--checkpoints", *args]),
                  patch.object(network, "build_benchmark") as build, patch.object(network, "run") as run):
                if platform != "win32" or ci:
                    with self.assertRaises(SystemExit):
                        network.check()
                    build.assert_not_called()
                    run.assert_not_called()
                else:
                    network.check()
                    build.assert_called_once_with("throughput", Path("probe/throughput/probe_throughput"))
                    run.assert_called_once_with(sys.executable, "-B", "-m", "bench.network.throughput.running", *split)

    @patch.object(sys, "platform", "linux")
    def test_linux_keeps_the_capacity_diagnostic(self):
        with patch.object(sys, "argv", ["network", "capacity"]), patch.object(network, "measure") as measure:
            network.check()
            measure.assert_called_once_with("capacity", None)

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

    @patch.object(sys, "platform", "linux")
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

    @patch.object(sys, "platform", "linux")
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

    def test_playback_cancellations_use_one_audited_peer_for_all_sizes(self):
        for host in ("darwin", "linux"):
            with (self.subTest(host=host), patch.object(sys, "platform", host),
                  patch.object(sys, "argv", ["network", "playback", "--cancels"]),
                  patch.object(network, "build_benchmark") as build,
                  patch.object(network, "run") as run):
                network.check()
                build.assert_called_once_with("playback", Path("probe/playback/probe_cancels"))
                run.assert_called_once_with(sys.executable, "-B", "-m", "bench.network.playback.cancels")

    @patch.object(sys, "platform", "linux")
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

    @patch.object(sys, "platform", "linux")
    def test_a_prior_charge_reaches_both_admission_and_the_playback_supervisor(self):
        with (patch.object(sys, "argv", ["network", "playback", "--hot-v1", "run", "--prior-mib", "64"]),
              patch.object(network, "build_benchmark"), patch.object(network, "run") as run):
            network.check()
            self.assertEqual([c.args[-2:] for c in run.call_args_list], [("admit", "64"), ("run", "64")])

    @patch.object(sys, "platform", "linux")
    def test_seeding_selects_only_the_requested_senders_without_a_source_quota(self):
        for mode in ("paired", "bare", "managed", "receivers"):
            with (self.subTest(mode=mode),
                  patch.object(sys, "argv", ["network", "throughput", "--seeding", mode]),
                  patch.object(network, "measure") as measure):
                network.check()
                measure.assert_called_once_with("throughput", seeding=mode)

    def test_measurement_uses_the_audited_archives_and_isolated_executables(self):
        for host in ("win32", "linux", "darwin"):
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
                    role = "--profile-benchmark" if name == "capacity" and host == "darwin" else "--benchmark"
                    self.assertEqual(measured.args, (*linkage, role, *evidence, str(binary)))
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
