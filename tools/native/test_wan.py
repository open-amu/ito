"""Isolation, shaping and test discovery must all fail closed before an announce."""

import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import call, patch

import network
import wan
import wan_calibration
import wan_isolation


HEADER = "Iface\tDestination\tGateway Flags\n"
NO_DEFAULT = "0000 00 0000 00 0000 ffffffff 0001 0000 00200200 lo\n"
LOCAL = "0001 80 0000 00 0000 0000 0002 0000 80200001 lo\n"


class WanTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)
        patcher = patch.object(wan.dht_check, "exercise")
        self.addCleanup(patcher.stop)
        self.discovery = patcher.start()
        tls = patch.object(wan.wan_tls, "exercise", return_value={"cases": 6})
        self.addCleanup(tls.stop)
        self.tls = tls.start()
        lan = patch.object(wan.wan_lan, "exercise", return_value={"local_discovery": "passed",
                                                                "listener_mapping": "passed"})
        self.addCleanup(lan.stop)
        self.lan = lan.start()

    def test_only_the_expected_local_routes_and_kernel_reject_are_allowed(self):
        for table in ("", NO_DEFAULT + LOCAL + NO_DEFAULT):
            wan_isolation.verify_routes(["lo"], HEADER, table)
        for interfaces, v4, v6 in [
            ([], HEADER, ""),
            (["lo", "eth0"], HEADER, ""),
            (["lo"], "", ""),
            (["lo"], HEADER + "lo 00000000 00000000", ""),
            (["lo"], HEADER, NO_DEFAULT.replace("00200200", "00000001")),
            (["lo"], HEADER, LOCAL.replace("lo", "eth0")),
            (["lo"], HEADER, LOCAL.replace("0001", "abcd")),
            (["lo"], HEADER, LOCAL.replace("00 0000 0000", "00 0abc 0000")),
            (["lo"], HEADER, "unknown"),
        ]:
            with self.subTest(interfaces=interfaces, v4=v4, v6=v6), self.assertRaises(ValueError):
                wan_isolation.verify_routes(interfaces, v4, v6)

    def test_the_docker_fallback_refuses_to_change_an_existing_network(self):
        with (patch.object(Path, "is_file", return_value=True),
              patch.object(wan_isolation, "isolated", side_effect=ValueError),
              patch.object(wan_isolation.socket, "socket") as socket,
              self.assertRaises(ValueError)):
            wan_isolation.docker_address()
        socket.assert_not_called()

    def test_reusing_an_isolated_docker_alias_does_not_require_net_admin(self):
        with (patch.object(Path, "is_file", return_value=True),
              patch.object(wan_isolation, "isolated") as preflight,
              patch.object(wan_isolation, "verify_target") as verify,
              patch.object(wan_isolation.socket, "socket") as socket,
              patch.object(wan_isolation.socket, "if_nametoindex") as index):
            wan_isolation.docker_address()
        preflight.assert_called_once()
        verify.assert_called_once_with("11.0.0.1")
        socket.return_value.__enter__.return_value.bind.assert_called_once_with(("11.0.0.1", 0))
        index.assert_not_called()

    def test_isolated_preflight_and_a_nonempty_listing_are_required(self):
        with (patch.object(wan, "verify_target", side_effect=ValueError),
              patch.object(wan, "capture") as listing,
              patch.object(wan.subprocess, "run") as run,
              self.assertRaises(ValueError)):
            wan.exercise(Path("test"), Path("seed"), Path("dht"), Path("lan"), False, self.directory)
        self.lan.assert_not_called()
        listing.assert_not_called()
        run.assert_not_called()
        with (patch.object(wan, "verify_target"),
              patch.object(wan, "capture", return_value="0 tests, 0 benchmarks"),
              patch.object(wan.subprocess, "run") as run,
              self.assertRaises(ValueError)):
            wan.exercise(Path("test"), Path("seed"), Path("dht"), Path("lan"), False, self.directory)
        run.assert_not_called()

    def test_the_test_process_sees_only_the_current_modes_flags_and_fixture(self):
        for shaped in (False, True):
            with (self.subTest(shaped=shaped),
                  patch.dict(os.environ, ITO_LT_SEED="other", ITO_WAN_NETEM="1", ITO_ISOLATED_LAN="1"),
                  patch.object(wan, "verify_target") as verify,
                  patch.object(wan, "calibrate") as probe,
                  patch.object(wan, "capture", return_value="tracker::isolated_wan: test") as listing,
                  patch.object(wan, "collect") as run):
                wan.exercise(Path("test"), Path("seed"), Path("dht"), Path("lan"), shaped, self.directory)
                listing.assert_called_once_with("test", "isolated_wan", "--list")
                self.assertEqual(run.call_args.args[0][0:2], ["test", "isolated_wan"])
                env = run.call_args.args[1]
                self.assertEqual(env["ITO_ISOLATED_WAN"], "1")
                self.assertEqual(env["ITO_LT_SEED"], "seed")
                self.assertEqual(env.get("ITO_WAN_NETEM"), "1" if shaped else None)
                self.assertNotIn("ITO_ISOLATED_LAN", env)
                self.assertEqual(probe.call_count, int(shaped))
                targets = [wan.ADDRESS] if shaped else [wan.ADDRESS, *wan.IPV6_ADDRESSES]
                self.assertEqual(verify.call_args_list, [call(a) for a in targets] * 2)
        self.lan.assert_called_once_with(Path("lan"))
        self.discovery.assert_called_once_with(Path("dht"))
        self.tls.assert_called_once_with(Path("test"))

    def test_an_unshaped_or_excessively_lossy_path_cannot_pass_calibration(self):
        with (patch.object(wan_calibration, "verify_target"),
              patch.object(wan_calibration.socket, "socket"),
              patch.object(wan_calibration, "latencies") as echo,
              patch.object(wan_calibration, "loss") as loss,
              patch.object(wan_calibration, "throughput") as rate,
              patch("builtins.print")):
            echo.return_value = [20] * 32
            loss.return_value, rate.return_value = 0.1, 10
            evidence = {}
            wan_calibration.calibrate(evidence)
            self.assertEqual(evidence["rtt_us"], [20000] * 32)
            self.assertEqual(evidence["sent_datagrams"], wan_calibration.PACKETS)
            self.assertEqual(evidence["rate_mbit_s"], 10)
            self.assertEqual(evidence["loss_percent"], 0.1)
            for values in (([], 0.1, 10), ([1] * 32, 0.1, 10), ([20] * 32, 0, 10),
                           ([20] * 32, 1, 10), ([20] * 32, 0.1, 1000)):
                echo.return_value, loss.return_value, rate.return_value = values
                with self.subTest(values=values), self.assertRaises(ValueError):
                    wan_calibration.calibrate({})

    def test_the_plain_linux_contract_and_corresponding_seed_share_one_profile(self):
        with tempfile.TemporaryDirectory() as directory:
            build = Path(directory)
            seed = build / "probe/probe_seed"
            seed.parent.mkdir()
            seed.touch()
            for release in (True, False):
                with (patch.object(wan, "prepare", return_value="host") as prepare,
                      patch.object(wan, "capture", return_value="{}") as cargo,
                      patch.object(wan.dht_check, "executable", return_value=build / "dht"),
                      patch.object(wan.wan_lan, "executable", return_value=build / "lan") as local,
                      patch.object(wan, "contract_artifacts", return_value=(build / "peer", build)),
                      patch.object(wan, "artifacts", return_value=(build / "abi", build))):
                    self.assertEqual(wan.binaries(release),
                                     (build / "peer", seed.resolve(), build / "dht", build / "lan"))
                    self.assertEqual("--release" in local.call_args.args[0], release)
                    self.assertEqual(local.call_args.args[1], build)
                    prepare.assert_called_once_with(release, "")
                    for command in cargo.call_args_list:
                        self.assertEqual("--release" in command.args, release)
                        for flag in ("--locked", "--offline", "--no-default-features", "native"):
                            self.assertIn(flag, command.args)
                    self.assertIn("--no-run", cargo.call_args.args)
                    self.assertIn("libtorrent_peer", cargo.call_args.args)

    def test_the_network_entry_requires_explicit_unshaped_mode(self):
        for release, unshaped in ((False, False), (True, False), (True, True)):
            flags = (["--release"] if release else []) + (["--unshaped"] if unshaped else [])
            with (patch.object(sys, "argv", ["network", "wan", *flags]),
                  patch.object(wan, "check") as check):
                network.check()
                check.assert_called_once_with(release, unshaped)
