"""Require one named Rust success for every requested Windows file contract."""

from collections import Counter
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from fixtures import require_admin, substituted, verified_fixture
from sync_root import sync_root

ROOT = Path(__file__).resolve().parents[2]
TARGET = "x86_64-pc-windows-msvc"
WINDOWS = ("--manifest-path", "tests/Cargo.toml", "--test", "windows", "--features", "windows-fixtures")
ROOTS = ("--manifest-path", "tests/Cargo.toml", "--test", "roots")
SYS = ("-p", "ito-winfs-sys", "--lib", "--features", "windows-admin")
PROCESS = ("-p", "ito-process-sys", "--lib")
SQLITE = ("-p", "ito-sqlite", "--lib")
OBSERVATIONS = (
    "windows::tests::the_current_process_has_a_stable_creation_time_and_is_alive",
    "windows::tests::a_reused_number_with_a_different_creation_time_means_the_old_owner_is_gone",
    "windows::tests::zero_fields_cannot_establish_exit",
    "windows::tests::only_an_unassigned_number_can_prove_exit_when_open_fails",
    "windows::tests::a_denied_creation_time_or_wait_cannot_prove_exit",
    "windows::tests::a_retained_process_with_exit_code_259_is_gone",
)
REOPEN = "process_lock::file::tests::reopen::"
HANDOFF = (
    REOPEN + "a_killed_owner_without_a_seal_can_be_recovered_twice",
    REOPEN + "a_live_owner_without_its_descriptor_blocks_open_until_killed",
    REOPEN + "coverage::the_same_process_cannot_reopen_after_losing_its_descriptor",
    REOPEN + "coverage::a_reused_pid_retains_coverage_but_an_unknown_owner_loses_it_permanently",
    REOPEN + "coverage::a_cancelled_startup_keeps_the_mark_and_prior_coverage_across_two_reopens",
    REOPEN + "coverage::replacing_either_file_or_both_does_not_transfer_coverage",
    REOPEN + "coverage::a_free_second_open_cannot_attest_even_with_a_complete_unchanged_stamp",
    REOPEN + "interruptions::a_failed_sync_during_open_cannot_leave_a_live_reservation",
    REOPEN + "interruptions::a_kill_between_any_two_open_writes_cannot_admit_an_excluded_execution",
    REOPEN + "interruptions::a_torn_owner_write_loses_coverage_even_with_the_original_mark_and_inode",
    REOPEN + "windows::the_pins_protect_both_names_and_a_changed_record_revokes_proof",
    "process_lock::file::windows::tests::the_directory_and_both_files_must_match_the_full_volume_and_object_numbers",
    "process_lock::tests::only_clean_shutdown_and_returning_every_registration_allow_reopening",
)
LOCAL = (
    "paths::non_disk_roots_and_ambiguous_components_are_refused",
    "paths::a_case_sensitive_root_still_rejects_ambiguous_targets_before_reservation",
    "paths::a_conflicting_share_is_retryable_after_the_external_handle_closes",
    "privacy::inherit_only_write_access_cannot_reach_managed_children",
    "privacy::a_low_integrity_root_is_rejected_before_sealing",
    "privacy::a_low_integrity_payload_cannot_be_reopened",
    "records::windows_seal_lease_and_streams_bind_full_width_identities",
    "records::replacement_with_copied_or_missing_stream_cannot_authorize_a_reader",
    "records::dropping_only_the_named_stream_revokes_access_to_the_original_payload",
    "records::registration_uses_a_persistent_private_lock_for_the_full_identity",
    "locks::reader_pins_exclude_whole_file_locks_on_the_lease_and_payload",
    "locks::inheritance::a_surviving_child_inherits_no_database_lock_or_payload_handle",
)
JUNCTION = "registration::symlinks_and_untrusted_roots_cannot_be_adopted"
SUBST = "volumes::a_substituted_drive_cannot_replace_the_volume_root"
SYNC = "sync::an_unmarked_sync_parent_refuses_creation_without_leaving_either_directory"
RETRY = "sync::unregistering_the_sync_root_allows_both_original_names"
LINKS = (
    "admin::a_directory_symlink_cannot_register_a_private_root",
    "admin::a_file_symlink_to_the_original_member_cannot_grant_a_lease",
)
SHORT = "open::tests::short_name::a_short_alias_blocks_exclusive_creation_without_replacing_the_file"
EXTERNAL = {
    "mount": "volumes::a_mounted_volume_cannot_redirect_a_directory_open",
    "cloud": "volumes::a_cloud_placeholder_cannot_supply_a_managed_directory",
    "network": "volumes::a_mapped_network_drive_is_unavailable_before_traversal",
}


def run(suite, cases, **environment):
    command = ["cargo", "test", "--locked", "--release", "--target", TARGET, *suite, "--", "--exact",
               *cases, "--test-threads=1", "--format=pretty", "--color=never"]
    result = subprocess.run(command, cwd=ROOT, env={**os.environ, **environment},
                            stdout=subprocess.PIPE, encoding="utf-8")
    if result.returncode:
        raise ValueError(f"Windows contract failure ({result.returncode}): " + ", ".join(cases))
    # An empty filter, ignored case or another passing test cannot stand in
    # for any member of this group. Do not emit receipts until all groups pass.
    actual = Counter(line for line in result.stdout.splitlines()
                     if line.startswith("test ") and not line.startswith("test result:"))
    if actual != Counter(f"test {case} ... ok" for case in cases):
        raise ValueError("missing or unexpected Windows contract results: " + ", ".join(cases))


def check(kind, *args):
    if kind == "admin":
        require_admin()
        run(WINDOWS, LINKS, ITO_WINDOWS_ADMIN="1")
        run(SYS, [SHORT], ITO_WINDOWS_ADMIN="1")
        return (*LINKS, SHORT)
    if kind == "local":
        run(ROOTS, [JUNCTION])
        run(WINDOWS, LOCAL)
        with substituted() as environment:
            run(WINDOWS, [SUBST], **environment)
        with tempfile.TemporaryDirectory() as scratch:
            with sync_root(scratch) as environment:
                run(WINDOWS, [SYNC], **environment)
            run(WINDOWS, [RETRY], **environment)
        run(PROCESS, OBSERVATIONS)
        run(SQLITE, HANDOFF)
        return (JUNCTION, *LOCAL, SUBST, SYNC, RETRY, *OBSERVATIONS, *HANDOFF)
    case = EXTERNAL[kind]
    with verified_fixture(kind, *args) as environment:
        run(WINDOWS, [case], **environment)
    return (case,)


def main(args):
    if not ((len(args) == 1 and args[0] in ("local", "admin"))
            or (len(args) == 2 and args[0] in EXTERNAL)):
        print("usage: tools/check.py windows-files {local|admin|{mount|cloud|network} PATH}",
              file=sys.stderr)
        return 2
    if sys.platform != "win32":
        raise ValueError("Windows file contracts require an x64 MSVC host")
    host = subprocess.check_output(["rustc", "-vV"], cwd=ROOT, encoding="utf-8")
    if f"host: {TARGET}" not in host.splitlines():
        raise ValueError(f"expected {TARGET}")
    for case in check(*args):
        print("ITO_WINDOWS_FILE_OK", case)
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"FAIL: {error}")
