"""A missing lease receipt or a skipped namespace check must fail the LAN gate."""

import json
from pathlib import Path
import subprocess
import unittest
from unittest.mock import call, patch

import wan_isolation
import wan_lan


PROOF = b"ITO_LAN membership=passed\nITO_LAN mapping=passed\n"


class LocalChecks(unittest.TestCase):
    def test_only_the_two_fixed_private_aliases_extend_the_topology(self):
        self.assertEqual(wan_lan.ADDRESSES, ("192.168.253.1", "192.168.253.2"))
        with patch.object(wan_isolation, "isolated") as verify:
            for address in ("0.0.0.0", "127.0.0.1", "192.168.253.3", "239.192.152.143"):
                with self.assertRaisesRegex(ValueError, "fixture"):
                    wan_isolation.docker_address(address)
                with self.assertRaisesRegex(ValueError, "fixture"):
                    wan_isolation.verify_target(address)
            verify.assert_not_called()

    def test_the_lan_binary_must_reuse_the_audited_native_archive(self):
        def artifact(name):
            return json.dumps({"reason": "compiler-artifact", "target": {"kind": ["lib"], "name": name},
                               "features": ["native"], "profile": {"test": name == "ito_libtorrent"},
                               "executable": __file__, "package_id": name})

        driver = artifact("ito_libtorrent")
        bridge = artifact("ito_lt_sys")
        build = Path("audit")
        with patch.object(wan_lan, "capture") as capture, patch.object(wan_lan, "archive") as archive:
            capture.return_value = driver + "\n" + bridge
            archive.return_value = build
            self.assertEqual(wan_lan.executable(["--offline"], build), Path(__file__).resolve())
            capture.assert_called_once_with("cargo", "test", "--offline", "--no-run", "--lib",
                                            "-p", "ito-libtorrent")
            with self.assertRaisesRegex(ValueError, "bridge"):
                wan_lan.executable([], Path("unrelated"))
            for invalid in (driver, bridge, driver + "\n" + driver + "\n" + bridge,
                            driver.replace("native", "other") + "\n" + bridge):
                capture.return_value = invalid
                with self.assertRaisesRegex(ValueError, "LAN"):
                    wan_lan.executable([], build)

    def test_a_failed_preflight_never_starts_the_udp_tests(self):
        with (patch.object(wan_lan, "verify_target", side_effect=[None, ValueError]),
              patch.object(subprocess, "run") as launch, self.assertRaises(ValueError)):
            wan_lan.exercise(Path("driver"))
        launch.assert_not_called()

    def test_success_requires_both_receipts_exactly_once_and_a_clean_exit(self):
        with patch.object(wan_lan, "verify_target") as verify, patch.object(subprocess, "run") as launch:
            for code, output in [(0, b""), (1, PROOF), (0, PROOF * 2), (0, PROOF.splitlines()[0])]:
                launch.return_value = subprocess.CompletedProcess([], code, stdout=output)
                with self.assertRaisesRegex(ValueError, "confirmation"):
                    wan_lan.exercise(Path("driver"))
            verify.reset_mock()
            launch.return_value = subprocess.CompletedProcess([], 0, stdout=PROOF)
            evidence = wan_lan.exercise(Path("driver"))
            self.assertEqual(launch.call_args.kwargs["env"]["ITO_ISOLATED_LAN"], "1")
            self.assertEqual(verify.call_args_list, [call(address) for address in wan_lan.ADDRESSES]*2)
            self.assertEqual(evidence, {"local_discovery": "passed", "listener_mapping": "passed"})
