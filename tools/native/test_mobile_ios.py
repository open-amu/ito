"""A successful launch is insufficient without a killed writer and two retained claims."""

from pathlib import Path
import sqlite3
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import mobile_ios


def database(documents):
    private = documents / "private"
    private.mkdir()
    with sqlite3.connect(private / "tasks.db") as db:
        db.executescript("""
            CREATE TABLE tasks(task_id, desired, control_version, released, checkpoint_serial);
            CREATE TABLE claims(task_id, execution_id, output_id);
            CREATE TABLE executions(task_id, execution_id, generation, active);
            CREATE TABLE bindings(execution_id, binding_id, instance_id, instance_epoch, active);
            CREATE TABLE session_exits(execution_id);
            CREATE TABLE shutdown_marker(singleton, clean);
            INSERT INTO shutdown_marker VALUES (1,0);
            INSERT INTO tasks VALUES (3,'run',2,0,1);
            INSERT INTO claims VALUES (3,7,1);
            INSERT INTO executions VALUES (3,7,1,1);
            INSERT INTO bindings VALUES (7,9,1,1,1);
        """)
    db.close()


class SimulatorTests(unittest.TestCase):
    def test_link_the_simulator_archive_with_the_platform_effects_it_uses(self):
        with tempfile.TemporaryDirectory() as directory:
            folder = Path(directory)
            source = folder / "generated"
            archive = folder / "libito_ffi.a"

            def compile_probe(args, *, check):
                self.assertTrue(check)
                self.assertEqual(args[:4], ["xcrun", "--sdk", "iphonesimulator", "swiftc"])
                self.assertEqual(args[args.index("-target") + 1], "arm64-apple-ios15.0-simulator")
                self.assertIn(str(source / "ito_profile.swift"), args)
                self.assertEqual(args.count(str(archive)), 1)
                self.assertIn("-lc++", args)
                self.assertEqual([args[i + 1] for i, flag in enumerate(args) if flag == "-framework"],
                                 ["Security", "SystemConfiguration"])
                Path(args[args.index("-o") + 1]).write_bytes(b"probe")

            with (patch.object(subprocess, "check_output", return_value="SDK"),
                  patch.object(subprocess, "run", side_effect=compile_probe)):
                mobile_ios.build(archive, source, folder)

    def replay(self, change=None, fail=None):
        with tempfile.TemporaryDirectory() as directory:
            documents = Path(directory) / "Documents"
            documents.mkdir()
            device = "00000000-0000-4000-8000-000000000001"
            self.steps = []

            def run(argv, *, check, **options):
                self.assertTrue(check)
                if argv[0] == "codesign":
                    return subprocess.CompletedProcess(argv, 0)
                self.assertEqual(argv[:2], ["xcrun", "simctl"])
                self.assertIn(device, argv)
                step = argv[2]
                self.steps.append(step)
                if step == fail:
                    raise subprocess.CalledProcessError(1, argv)
                if step == "launch":
                    role = options["env"]["SIMCTL_CHILD_ITO_MOBILE_PHASE"]
                    self.steps.append(role)
                    if role == "writer":
                        database(documents)
                    else:
                        with sqlite3.connect(documents / "private/tasks.db") as db:
                            if role == "remove":
                                db.execute("UPDATE tasks SET desired='removed', control_version=3")
                            if change:
                                db.execute(change)
                        db.close()
                    (documents / role).write_text("ok")
                result = directory if step == "get_app_container" else ""
                return subprocess.CompletedProcess(argv, 0, result)

            with (patch.object(mobile_ios, "build", return_value=Path(__file__)),
                  patch.object(mobile_ios, "create", return_value=device),
                  patch.object(subprocess, "run", side_effect=run), patch("builtins.print")):
                mobile_ios.exercise(Path("libito_ffi.a"), Path("generated"))

    def test_two_reopens_inspect_the_exact_owner_after_each_termination(self):
        self.replay()
        self.assertEqual(self.steps, [
            "boot", "bootstatus", "install", "get_app_container", "launch", "writer",
            "terminate", "launch", "remove", "terminate", "launch", "reopen",
            "terminate", "launch", "repeat",
            "terminate", "shutdown", "delete",
        ])

    def test_missing_or_superseded_writer_cannot_pass_as_exit_evidence(self):
        for change in ("DELETE FROM claims", "UPDATE bindings SET active=0",
                       "UPDATE bindings SET binding_id=10", "UPDATE tasks SET released=1",
                       "INSERT INTO session_exits VALUES (7)",
                       "UPDATE tasks SET checkpoint_serial=NULL",
                       "UPDATE shutdown_marker SET clean=1",
                       "UPDATE tasks SET desired='run', control_version=2",
                       "INSERT INTO executions VALUES (3,8,2,0)"):
            with self.subTest(change=change), self.assertRaises(ValueError):
                self.replay(change)
            self.assertEqual(self.steps[-2:], ["shutdown", "delete"])

    def test_no_stale_or_unconfirmed_marker_can_advance_the_probe(self):
        with tempfile.TemporaryDirectory() as directory:
            docs = Path(directory)
            marker = docs / "writer"
            marker.write_bytes(b"ok")
            with (patch.object(mobile_ios, "simulator") as run, patch("builtins.print")):
                with self.assertRaisesRegex(ValueError, "prior result"):
                    mobile_ios.phase("device", "probe", docs, "writer")
                run.assert_not_called()
                marker.unlink()
                with (patch.object(mobile_ios.time, "monotonic", side_effect=[0, 30]),
                      self.assertRaisesRegex(ValueError, "not confirmed")):
                    mobile_ios.phase("device", "probe", docs, "writer")
                run.assert_called_once()

    def test_no_alias_may_target_an_existing_simulator(self):
        with (patch.object(mobile_ios, "build"), patch.object(mobile_ios, "create", return_value="booted"),
              patch.object(subprocess, "run") as run, self.assertRaises(ValueError)):
            mobile_ios.exercise(Path("library"), Path("bindings"))
        run.assert_not_called()

    def test_failure_does_not_relaunch_and_always_discards_the_new_simulator(self):
        for step in ("install", "launch", "terminate", "shutdown"):
            with self.subTest(step=step), self.assertRaises(subprocess.CalledProcessError):
                self.replay(fail=step)
            self.assertEqual(self.steps.count(step), 1)
            self.assertEqual(self.steps[-2:], ["shutdown", "delete"])
