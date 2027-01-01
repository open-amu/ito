"""A successful launch is insufficient without a killed writer and two retained claims."""

from pathlib import Path
import sqlite3
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import mobile_ios


def database(private):
    private.mkdir()
    with sqlite3.connect(private / "tasks.db") as db:
        db.executescript("""
            CREATE TABLE tasks(task_id, desired, control_version, released, checkpoint_serial, output_id, recheck);
            CREATE TABLE claims(task_id, execution_id, output_id);
            CREATE TABLE executions(task_id, execution_id, generation, active);
            CREATE TABLE bindings(execution_id, binding_id, instance_id, instance_epoch, active);
            CREATE TABLE session_exits(execution_id);
            CREATE TABLE shutdown_marker(singleton, clean);
            CREATE TABLE recheck_requests(task_id, control_version, execution_id, operation_id, finished_seq);
            INSERT INTO shutdown_marker VALUES (1,0);
            INSERT INTO tasks VALUES (3,'run',2,0,1,1,'idle');
            INSERT INTO claims VALUES (3,7,1);
            INSERT INTO executions VALUES (3,7,1,1);
        """)
        if private.name == "choices":
            db.execute("UPDATE tasks SET desired='paused', checkpoint_serial=NULL")
        else:
            db.execute("INSERT INTO bindings VALUES (7,9,1,1,1)")
    db.close()


def launch(documents, role, change):
    original = role in ("writer", "remove", "reopen", "repeat")
    directory = documents / ("private" if original else "choices")
    if role in ("writer", "select"):
        database(directory)
    with sqlite3.connect(directory / "tasks.db") as db:
        if role == "remove":
            db.execute("UPDATE tasks SET desired='removed', control_version=3")
        elif role == "running":
            db.execute("UPDATE tasks SET desired='run', control_version=3, checkpoint_serial=1")
            db.execute("INSERT INTO bindings VALUES (7,15,2,3,1)")
        elif role == "recheck":
            db.execute("UPDATE tasks SET control_version=4, recheck='retiring'")
            db.execute("INSERT INTO recheck_requests VALUES (3,4,7,42,NULL)")
        if change:
            db.executescript(change)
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
                for name in ("mobile_ios.swift", "mobile_choices.swift"):
                    self.assertEqual(args.count(str(Path(mobile_ios.__file__).with_name(name))), 1)
                self.assertEqual(args.count(str(archive)), 1)
                self.assertIn("-lc++", args)
                self.assertEqual([args[i + 1] for i, flag in enumerate(args) if flag == "-framework"],
                                 ["Security", "SystemConfiguration"])
                Path(args[args.index("-o") + 1]).write_bytes(b"probe")

            with (patch.object(subprocess, "check_output", return_value="SDK"),
                  patch.object(subprocess, "run", side_effect=compile_probe)):
                mobile_ios.build(archive, source, folder)

    def replay(self, change=None, fail=None, at="remove"):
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
                    launch(documents, role, change if role == at else None)
                    (documents / role).write_text("ok")
                result = directory if step == "get_app_container" else ""
                return subprocess.CompletedProcess(argv, 0, result)

            with (patch.object(mobile_ios, "build", return_value=Path(__file__)),
                  patch.object(mobile_ios, "create", return_value=device),
                  patch.object(mobile_ios, "sqlite3", wraps=sqlite3) as observed,
                  patch.object(subprocess, "run", side_effect=run), patch("builtins.print")):
                mobile_ios.exercise(Path("libito_ffi.a"), Path("generated"))
                copies = [call.args[0] for call in observed.connect.call_args_list]
                self.assertTrue(all(not path.is_relative_to(documents) for path in copies))
                self.assertEqual([path.parent.name for path in copies],
                                 [self.steps[i - 1] for i, step in enumerate(self.steps) if step == "terminate"])

    def test_two_reopens_inspect_the_exact_owner_after_each_termination(self):
        self.replay()
        self.assertEqual(self.steps, [
            "boot", "bootstatus", "install", "get_app_container", "launch", "writer",
            "terminate", "launch", "remove", "terminate", "launch", "reopen",
            "terminate", "launch", "repeat",
            "terminate", "launch", "select", "terminate", "launch", "selected",
            "terminate", "launch", "selectedAgain", "terminate", "launch", "running",
            "terminate", "launch", "recheck", "terminate", "launch", "checked",
            "terminate", "launch", "checkedAgain",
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

    def test_paused_reselection_must_retain_the_single_claim_without_a_writer(self):
        for role, change in (
            ("select", "UPDATE tasks SET control_version=1"),
            ("select", "UPDATE tasks SET desired='run'"),
            ("select", "INSERT INTO bindings VALUES (7,15,2,3,1)"),
            ("selected", "UPDATE tasks SET released=1"),
            ("selected", "INSERT INTO claims VALUES (8,8,2)"),
            ("selected", "DELETE FROM claims"),
            ("selected", "UPDATE claims SET execution_id=8; UPDATE executions SET execution_id=8"),
            ("selectedAgain", "UPDATE claims SET output_id=2; UPDATE tasks SET output_id=2"),
            ("selectedAgain", "UPDATE executions SET generation=2"),
            ("selectedAgain", "INSERT INTO session_exits VALUES (7)"),
        ):
            with self.subTest(role=role, change=change), self.assertRaises(ValueError):
                self.replay(change, at=role)
            self.assertEqual(self.steps[-4:], [role, "terminate", "shutdown", "delete"])

    def test_recheck_cannot_replace_the_writer_or_complete_without_exit_evidence(self):
        for role, change in (
            ("running", "UPDATE tasks SET checkpoint_serial=NULL"),
            ("running", "UPDATE tasks SET control_version=2"),
            ("running", "UPDATE bindings SET active=0"),
            ("recheck", "UPDATE tasks SET control_version=3"),
            ("recheck", "UPDATE tasks SET recheck='queued'"),
            ("recheck", "UPDATE bindings SET binding_id=16"),
            ("recheck", "DELETE FROM recheck_requests"),
            ("checked", "UPDATE bindings SET instance_epoch=4"),
            ("checked", "UPDATE recheck_requests SET execution_id=8"),
            ("checked", "UPDATE recheck_requests SET control_version=3"),
            ("checked", "INSERT INTO recheck_requests VALUES (3,4,7,43,NULL)"),
            ("checkedAgain", "UPDATE recheck_requests SET operation_id=43"),
            ("checkedAgain", "UPDATE recheck_requests SET finished_seq=99"),
            ("checkedAgain", "INSERT INTO session_exits VALUES (7)"),
            ("checkedAgain", "INSERT INTO bindings VALUES (8,16,2,4,1)"),
        ):
            with self.subTest(role=role, change=change), self.assertRaises(ValueError):
                self.replay(change, at=role)
            self.assertEqual(self.steps[-4:], [role, "terminate", "shutdown", "delete"])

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
