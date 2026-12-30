"""No other test, directory type or runner may certify a missing case."""

from contextlib import nullcontext, redirect_stdout
from io import StringIO
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

import contracts
import fixtures
import sync_root


def successes(cases):
    return "".join(f"test {case} ... ok\n" for case in cases)


class ReceiptTests(unittest.TestCase):
    def setUp(self):
        def replace(obj, name, **kwargs):
            mock = patch.object(obj, name, **kwargs)
            self.addCleanup(mock.stop)
            return mock.start()

        replace(sys, "platform", new="win32")
        replace(contracts.subprocess, "check_output", return_value="host: " + contracts.TARGET)
        self.run_cargo = replace(contracts.subprocess, "run")
        self.run_cargo.return_value.returncode = 0

    def test_missing_duplicate_ignored_or_extra_results_never_count(self):
        ok = successes(contracts.LINKS)
        for output in ("", ok.splitlines()[0], ok + ok, ok.replace("ok", "ignored", 1),
                       ok + "test another ... ok\n", ok.replace("ok", "FAILED", 1)):
            with self.subTest(output=output), self.assertRaises(ValueError):
                self.run_cargo.return_value.stdout = output
                contracts.run(contracts.WINDOWS, contracts.LINKS)

    def test_nonzero_exit_defeats_complete_output(self):
        self.run_cargo.return_value.returncode = 1
        self.run_cargo.return_value.stdout = successes(contracts.LOCAL)
        with self.assertRaises(ValueError):
            contracts.run(contracts.WINDOWS, contracts.LOCAL)

    def test_every_local_check_including_both_sync_phases_must_run(self):
        child = {"ITO_SYNC_CHILD": "temporary child"}
        with patch.object(contracts, "substituted", return_value=nullcontext({})), \
                patch.object(contracts, "sync_root", return_value=nullcontext(child)), \
                patch.object(contracts, "run") as run, redirect_stdout(StringIO()) as output:
            self.assertEqual(contracts.main(["local"]), 0)
        self.assertEqual([entry.args[0] for entry in run.call_args_list],
                         [contracts.ROOTS, contracts.WINDOWS, contracts.WINDOWS,
                          contracts.WINDOWS, contracts.WINDOWS,
                          contracts.PROCESS, contracts.SQLITE])
        reject, retry = run.call_args_list[3:5]
        self.assertEqual((reject.args[1], reject.kwargs), ([contracts.SYNC], child))
        self.assertEqual((retry.args[1], retry.kwargs), ([contracts.RETRY], child))
        cases = [test for entry in run.call_args_list for test in entry.args[1]]
        self.assertIn("locks::inheritance::a_surviving_child_inherits_no_database_lock_or_payload_handle", cases)
        self.assertIn("windows::tests::a_retained_process_with_exit_code_259_is_gone", cases)
        self.assertIn("process_lock::file::tests::reopen::a_killed_owner_without_a_seal_can_be_recovered_twice",
                      cases)
        self.assertEqual(len(cases), 35)
        self.assertEqual(len(set(cases)), len(cases))
        self.assertEqual(output.getvalue().splitlines(), ["ITO_WINDOWS_FILE_OK " + c for c in cases])

    def test_admin_cases_require_both_ci_and_an_elevated_token(self):
        for ci in ("false", "true"):
            with self.subTest(ci=ci), patch.dict(os.environ, GITHUB_ACTIONS=ci), \
                    patch.object(fixtures, "api") as api, self.assertRaises(ValueError):
                api.return_value.return_value = ci == "false"
                contracts.main(["admin"])
        self.run_cargo.assert_not_called()

    def test_admin_receipts_require_both_link_kinds_and_the_short_alias(self):
        links, alias = contracts.LINKS, [contracts.SHORT]
        self.run_cargo.side_effect = [
            contracts.subprocess.CompletedProcess([], 0, successes(cases)) for cases in (links, alias)
        ]
        with patch.object(contracts, "require_admin") as guard, redirect_stdout(StringIO()) as output:
            self.assertEqual(contracts.main(["admin"]), 0)
        guard.assert_called_once_with()
        self.assertEqual(output.getvalue().splitlines(),
                         ["ITO_WINDOWS_FILE_OK " + name for name in (*links, *alias)])
        self.assertEqual(len(output.getvalue().splitlines()), 3)

    def test_missing_short_name_suppresses_even_the_link_receipts(self):
        self.run_cargo.return_value.stdout = successes(contracts.LINKS)
        with patch.object(contracts, "require_admin"), redirect_stdout(StringIO()) as output:
            with self.assertRaises(ValueError):
                contracts.main(["admin"])
        self.assertEqual(output.getvalue(), "")
        links, short = self.run_cargo.call_args_list
        for command in (links, short):
            self.assertIn("--exact", command.args[0])
            self.assertIn("--locked", command.args[0])
            self.assertIn("--release", command.args[0])
        self.assertIn("windows-fixtures", links.args[0])
        self.assertIn("windows-admin", short.args[0])
        self.assertIn(contracts.SHORT, short.args[0])
        self.assertEqual(short.kwargs["env"]["ITO_WINDOWS_ADMIN"], "1")

    def test_external_checks_use_only_the_identified_directory_and_exact_case(self):
        for kind, name in contracts.EXTERNAL.items():
            value = "M:\\" if kind == "network" else r"D:\fixture folder"
            self.run_cargo.return_value.stdout = successes([name])
            with self.subTest(kind=kind), redirect_stdout(StringIO()) as output, \
                    patch.object(contracts, "verified_fixture",
                                 return_value=nullcontext({"ITO_WINDOWS_FIXTURE": value})) as verify:
                self.assertEqual(contracts.main([kind, value]), 0)
                verify.assert_called_once_with(kind, value)
                self.assertEqual(output.getvalue(), "ITO_WINDOWS_FILE_OK " + name + "\n")
                self.assertEqual(self.run_cargo.call_args.kwargs["env"]["ITO_WINDOWS_FIXTURE"], value)


class FixtureTests(unittest.TestCase):
    def test_only_a_successful_registration_is_undone_even_if_the_contract_fails(self):
        for result in (0, 1):
            with self.subTest(result=result), tempfile.TemporaryDirectory() as scratch, \
                    patch.object(sync_root, "local_directory", return_value=True), \
                    patch.object(sync_root, "membership", side_effect=[None, 7, 7]), \
                    patch.object(sync_root, "directory_tag", return_value=(0x10, 0)), \
                    patch.object(sync_root, "pin_directory", return_value=nullcontext()), \
                    patch.object(sync_root, "api") as api:
                api.return_value.side_effect = [result, 0]
                with self.assertRaisesRegex(ValueError, "register" if result else "contract"):
                    with sync_root.sync_root(scratch):
                        raise ValueError("contract failed")
                root = str(Path(scratch) / "sync")
                calls = api.return_value.call_args_list
                self.assertEqual((calls[0].args[0], calls[0].args[-1]), (root, 0))
                self.assertEqual([call.args for call in calls[1:]], [] if result else [(root,)])

    def test_external_checks_reject_unc_devices_patterns_and_relative_names_before_lookup(self):
        for path in (r"\\server\share", r"\\?\D:\alias", "D:relative", r"D:\..\child",
                     r"D:\*", r"D:\name:stream", r"D:\name."):
            with self.subTest(path=path), patch.object(fixtures, "api") as api:
                with self.assertRaises(ValueError):
                    fixtures.external("mount", path)
                api.assert_not_called()

    def test_a_junction_alone_does_not_establish_a_volume_mount(self):
        with patch.object(fixtures, "api") as api, patch.object(fixtures, "mounted", return_value=False), \
                patch.object(fixtures.stat, "IO_REPARSE_TAG_MOUNT_POINT", 0xA0000003, create=True), \
                patch.object(fixtures, "directory_tag", return_value=(0x410, 0xA0000003)):
            api.return_value.return_value = 3
            with self.assertRaisesRegex(ValueError, "volume mounted"):
                fixtures.external("mount", r"D:\junction")

    def test_a_local_or_disconnected_drive_cannot_certify_remote_rejection(self):
        with patch.object(fixtures, "api") as api, patch.object(Path, "is_dir", return_value=False):
            for kind in (3, 4):
                api.return_value.return_value = kind
                with self.assertRaises(ValueError):
                    fixtures.external("network", "M:\\")

    def test_invalid_cloud_state_or_an_unmarked_sync_root_is_not_a_placeholder(self):
        with patch.object(fixtures, "api") as api:
            for placeholder_state in (0, 2, 0xFFFF_FFFF):
                api.return_value.return_value = placeholder_state
                self.assertFalse(fixtures.placeholder(0, 0))
            api.return_value.return_value = 5
            self.assertTrue(fixtures.placeholder(0, 0))

    def test_a_changed_or_unreadable_fixture_cannot_produce_a_receipt(self):
        path = r"D:\fixture"
        env = {"ITO_WINDOWS_FIXTURE": path}
        with patch.object(fixtures, "external", side_effect=[env, env, ValueError("changed")]), \
                patch.object(fixtures, "pin_directory", return_value=nullcontext()):
            with self.assertRaisesRegex(ValueError, "changed"):
                with fixtures.verified_fixture("mount", path) as actual:
                    self.assertEqual(actual, env)
        with patch.object(fixtures, "external", return_value=env), \
                patch.object(fixtures, "pin_directory", side_effect=PermissionError):
            with self.assertRaises(PermissionError):
                with fixtures.verified_fixture("cloud", path):
                    self.fail("unable to inspect the entry")

    def test_subst_cleanup_uses_the_exact_temporary_target_even_on_failure(self):
        with patch.object(fixtures, "api") as api, patch.object(fixtures, "free_letter", return_value="Z:"), \
                patch.object(os.path, "samefile", return_value=True):
            with self.assertRaisesRegex(ValueError, "fixture failed"):
                with fixtures.substituted() as env:
                    raise ValueError("fixture failed")
            create, remove = api.return_value.call_args_list
        target = "\\??\\" + env["ITO_SUBST_PARENT"]
        self.assertEqual(create.args, (9, "Z:", target))
        self.assertEqual(remove.args, (15, "Z:", target))
        self.assertFalse(Path(env["ITO_SUBST_PARENT"]).exists())

    if sys.platform == "win32":
        def test_an_ordinary_directory_cannot_certify_a_mount_or_cloud_placeholder(self):
            with tempfile.TemporaryDirectory() as parent:
                with fixtures.pin_directory(parent):
                    self.assertTrue(Path(parent).is_dir())
                for kind in ("mount", "cloud"):
                    with self.subTest(kind=kind), self.assertRaises(ValueError):
                        fixtures.external(kind, parent)


if __name__ == "__main__":
    unittest.main()
