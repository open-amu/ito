"""Exercise isolated setup, Docker teardown and bundle admission without Docker."""

import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))

from bench.network.wan import bundle, docker, setup
from bench.network.wan.scenario import MIB, Request, SCENARIOS

REVISION = "ab" * 20
IMAGE = "sha256:" + "ef" * 32
JOB = Request(REVISION, "asymmetric", "managed", MIB, 4, True)


class Guest(unittest.TestCase):
    def test_only_local_socket_and_immutable_id(self):
        for remote in ("tcp://192.0.2.1:2375", "unix://relative.sock", "ssh://remote"):
            with patch.dict(os.environ, DOCKER_HOST=remote), self.assertRaises(ValueError):
                docker.engine()
        with patch.dict(os.environ, DOCKER_HOST="unix:///tmp/docker.sock"):
            self.assertEqual(docker.engine(), ["docker", "--host", "unix:///tmp/docker.sock"])
        for image in ("latest", "repo:label", "ff" * 32, IMAGE[:-1], IMAGE + "0"):
            with self.assertRaises(ValueError):
                docker.digest(image)

    def test_network_and_data_cannot_reach_a_host_mount(self):
        identity = "f" * 64
        with patch.object(docker, "engine", return_value=["docker"]), \
             patch.object(docker.subprocess, "check_output", return_value=identity) as create, \
             patch.object(docker.subprocess, "run", side_effect=[TimeoutError, None]) as cleanup, \
             self.assertRaises(TimeoutError):
            docker.capture(IMAGE, JOB)
        argv, = create.call_args.args
        self.assertTrue({"--network=none", "--cap-drop=ALL", "--pull=never", "--read-only",
                         "--mount=type=volume,dst=/bench,volume-nocopy"} <= set(argv))
        self.assertFalse(any("bind" in item or "--privileged" in item for item in argv))
        self.assertEqual(cleanup.call_args.args[0], ["docker", "rm", "-fv", identity])

    def test_only_private_serving_ports_drive_the_asymmetric_band(self):
        with patch.object(setup, "reverse") as reverse:
            setup.configure_ports(b"ports 1 2 3 65535\n", JOB)
            self.assertEqual([call.args for call in reverse.call_args_list],
                             [("tcp", port) for port in (1, 2, 3, 65535)])
            for line in (b"1 2 3 4", b"ports 1 2 3", b"ports 1 2 3 3",
                         b"ports 1 2 3 65536", b"ports 1 2 3 --bad", b"ports 0 1 2 3"):
                with self.assertRaises(ValueError):
                    setup.configure_ports(line, JOB)
            self.assertEqual(reverse.call_count, 4)

    def test_seed_requires_qdisc_readback_in_both_bands(self):
        for fixed, expected in ((True, setup.SEED), (False, 0)):
            rows = "qdisc netem 10: seed 104729\nqdisc netem 20:"
            if fixed:
                rows += " seed 104729"
            with patch.object(setup, "tc", return_value=Mock(returncode=0, stdout=rows)) as tc:
                self.assertEqual(setup.shape(JOB.link), expected)
                self.assertTrue(all("lo" in call.args for call in tc.call_args_list))
                self.assertTrue(any("2mbit" in call.args for call in tc.call_args_list))
        with patch.object(setup, "tc", return_value=Mock(returncode=0, stdout="qdisc netem 10:")):
            with self.assertRaises(ValueError):
                setup.shape(JOB.link)
        with patch.object(setup, "tc") as tc:
            self.assertEqual(setup.shape(SCENARIOS["plain"]), 0)
            tc.assert_not_called()

    def test_pack_accepts_only_the_exact_sealed_inventory(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for directory in bundle.DIRECTORIES:
                (root / directory).mkdir(parents=True, exist_ok=True)
                (root / directory).chmod(0o755)
            for name in bundle.NAMES | {"manifest.json"}:
                (root / name).write_bytes(b"fixture")
                (root / name).chmod(0o755 if name in bundle.PROGRAMS else 0o644)
            expected = bundle.inventory(root)
            (root / "manifest.json").write_bytes(bundle.manifest(REVISION, expected))
            self.assertEqual(bundle.verify(root, REVISION), expected)
            with self.assertRaises(ValueError):
                bundle.verify(root, "ff" * 20)
            extra = root / "tests" / "extra"
            extra.symlink_to(root / "build.json")
            with self.assertRaises(ValueError):
                bundle.verify(root, REVISION)
            extra.unlink()
            (root / "network_throughput").write_bytes(b"changed")
            with self.assertRaises(ValueError):
                bundle.verify(root, REVISION)
