"""Require one named Rust success for every requested Windows file contract."""

from collections import Counter
import os
from pathlib import Path
import subprocess
import sys

from fixtures import require_admin, substituted, verified_fixture

ROOT = Path(__file__).resolve().parents[2]
TARGET = "x86_64-pc-windows-msvc"
WINDOWS = ("--manifest-path", "tests/Cargo.toml", "--test", "windows", "--features", "windows-fixtures")
ROOTS = ("--manifest-path", "tests/Cargo.toml", "--test", "roots")
SYS = ("-p", "ito-winfs-sys", "--lib", "--features", "windows-admin")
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
        return (JUNCTION, *LOCAL, SUBST)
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
