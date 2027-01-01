"""Build real target libraries and optionally exercise isolated system vaults."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[2]
WINDOWS = "x86_64-pc-windows-msvc"
TARGETS = {
    "aarch64-apple-darwin": "darwin",
    "aarch64-apple-ios": "darwin",
    "aarch64-apple-ios-sim": "darwin",
    "x86_64-unknown-linux-gnu": "linux",
    "x86_64-pc-windows-msvc": "win32",
    "aarch64-linux-android": "linux",
}
LIBRARIES = {"ito_network_sys", "ito_credentials", "ito_tracker", "rustls", "rustls_platform_verifier", "ring"}
# The macOS NDK uses this directory on both Apple Silicon and Intel.
ANDROID_TOOLS = {"darwin": "darwin-x86_64", "linux": "linux-x86_64"}


def cargo(command, target, *extra):
    base = ["cargo", command, "--locked", "--release", "--target", target,
            "-p", "ito-network-sys", "-p", "ito-tracker", "-p", "ito-credentials",
            "--features", "system-store"]
    return base + list(extra)


def archive_sizes(messages, target):
    required = LIBRARIES | {"ito_wintrust_sys"} if target == WINDOWS else LIBRARIES
    sizes = {}
    for line in messages.splitlines():
        message = json.loads(line)
        if message["reason"] != "compiler-artifact":
            continue
        name = message["target"]["name"]
        if target != WINDOWS and name == "ito_wintrust_sys":
            raise RuntimeError("unexpected Windows verifier on a non-Windows target")
        if name not in required:
            continue
        for value in message["filenames"]:
            path = Path(value)
            if path.suffix != ".rlib":
                continue
            if target not in path.parts or name in sizes:
                raise RuntimeError("wrong target or ambiguous library")
            sizes[name] = path.stat().st_size
    if sizes.keys() != required or not all(sizes.values()):
        raise RuntimeError("expected local network, TLS and system vault archives were not built")
    return sizes


def configure_android():
    ndk = Path(os.environ["ANDROID_NDK_HOME"]) / "toolchains/llvm/prebuilt" / ANDROID_TOOLS[sys.platform] / "bin"
    for key, name in [("CC", "aarch64-linux-android24-clang"), ("AR", "llvm-ar")]:
        path = ndk / name
        if not path.is_file():
            raise RuntimeError("Android NDK is required")
        os.environ[key + "_aarch64_linux_android"] = str(path)
    os.environ["CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER"] = os.environ["CC_aarch64_linux_android"]


TRUST_TEST = "tls::tests::platform_refuses_an_untrusted_tracker_before_announce"
TRUST_CONTROL = "tls::tests::platform::only_a_current_certificate_for_the_tracker_receives_the_request"
PROXY_TRUST_TEST = "http::proxy::tests::loopback::tls::windows::proxy_uses_cache_only_trust_in_either_builder_order"
WINDOWS_TRUST_TESTS = (
    "tests::only_a_current_chain_for_the_original_tracker_is_trusted",
    "tests::retrieval::a_missing_intermediate_is_rejected_without_fetching_the_aia_issuer",
    "tests::retrieval::unknown_revocation_status_does_not_trigger_ocsp_or_crl_downloads",
    "tests::revoked_staple_rejects_an_otherwise_trusted_leaf",
)
DPAPI_TESTS = (
    "windows::tests::concurrent_inserts_preserve_only_the_winners_key",
    "windows::tests::copied_blobs_are_rejected_in_other_slots_and_profiles",
    "windows::tests::empty_truncated_and_oversized_blobs_are_unavailable",
    "windows::tests::successful_insertion_leaves_only_the_slot_file",
)


def exercise_tests(target, package, required, *, features=(), simulator=None):
    """Run the target's own test binary and require a receipt for each selected case."""
    raw = subprocess.check_output(
        ["cargo", "test", "--locked", "--release", "--target", target, "-p", package,
         *features, "--lib", "--no-run", "--message-format=json-render-diagnostics"], encoding="utf-8")
    messages = [json.loads(line) for line in raw.splitlines()]
    binary, = [Path(item["executable"]) for item in messages if item.get("executable")
               and item["target"]["name"] == package.replace("-", "_")]
    command = [str(binary.resolve(strict=True)), "--exact", *required, "--test-threads=1", "--color=never"]
    if simulator is not None:
        output = simulator(*command)
    else:
        output = subprocess.check_output(command, timeout=90, encoding="utf-8")
    lines = output.splitlines()
    for name in required:
        if lines.count(f"test {name} ... ok") != 1:
            raise RuntimeError(f"required case was not exercised exactly once: {name}")


def exercise_trust(target, simulator=None):
    """Only desktop builds include the temporary CA and its matching trusted leaf."""
    desktop = target != "aarch64-apple-ios-sim"
    required = (TRUST_TEST, TRUST_CONTROL) if desktop else (TRUST_TEST,)
    if target == WINDOWS:
        required += (PROXY_TRUST_TEST,)
    exercise_tests(target, "ito-tracker", required, simulator=simulator)
    if target == WINDOWS:
        exercise_tests(target, "ito-wintrust-sys", WINDOWS_TRUST_TESTS)
        print("PASS: Windows proxy TLS selected cache-only trust and rejected a revoked staple", flush=True)
    print("PASS: untrusted platform TLS peer received no tracker announce", flush=True)
    if desktop:
        print("PASS: platform TLS accepted the valid tracker and rejected name, expiry and trust mismatches",
              flush=True)


def exercise_simulator(target, launch):
    exercise_trust(target, launch)
    exercise_tests(target, "ito-network-sys", ("tests::the_simulator_reads_its_own_interface_table_twice",),
                   simulator=launch)


def run_fixture(target):
    if target in ("aarch64-apple-darwin", WINDOWS, "x86_64-unknown-linux-gnu"):
        exercise_trust(target)
    if target == "aarch64-apple-darwin":
        subprocess.run(["cargo", "test", "-p", "ito-credentials", "--locked", "--release",
                        "--target", target, "--features", "system-store", "macos::tests::"], check=True)
        return
    if target == WINDOWS:
        exercise_tests(target, "ito-credentials", DPAPI_TESTS, features=("--features", "system-store"))
        print("PASS: DPAPI enforced single-writer publication, slot binding, blob checks and cleanup",
              flush=True)
    if target == "aarch64-linux-android":
        import store_android
        store_android.check()
        return
    if target == "aarch64-apple-ios":
        raise RuntimeError("device credentials cannot be accessed by CI")
    extra = []
    if target == "aarch64-apple-ios-sim":
        import store_ios as fixture
        # The simulator reads its per-application access group from Mach-O,
        # not from a device provisioning profile or the host keychain.
        group = ROOT / "adapters/ito-credentials/examples/system_store/Simulator.entitlements"
        extra = ["--", f"-Clink-arg=-Wl,-sectcreate,__TEXT,__entitlements,{group}"]
    else:
        import store_desktop as fixture
    built = subprocess.check_output(
        ["cargo", "rustc", "--locked", "--release", "--target", target, "-p", "ito-credentials",
         "--features", "system-store", "--example", "system_store_probe",
         "--message-format=json-render-diagnostics", *extra], encoding="utf-8")
    messages = [json.loads(line) for line in built.splitlines()]
    binary, = [Path(item["executable"]) for item in messages if item.get("executable")
               and item["target"]["name"] == "system_store_probe"]
    if target == "aarch64-apple-ios-sim":
        fixture.check(binary, lambda spawn: exercise_simulator(target, spawn))
    else:
        fixture.check(binary)
        if target == WINDOWS:
            print("PASS: DPAPI retained and rotated keys after forced process exit", flush=True)


def check():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("target", choices=TARGETS)
    parser.add_argument("--exercise", action="store_true", help="Run isolated platform tests")
    options = parser.parse_args()
    target = options.target
    # Cross-build archives locally. The emulator remains restricted to hosted Linux CI.
    if target == "aarch64-linux-android" and not options.exercise:
        if sys.platform not in ANDROID_TOOLS:
            parser.error("the Android NDK build requires a Linux or macOS host")
    elif sys.platform != TARGETS[target]:
        parser.error("use the target's native toolchain runner")
    os.chdir(ROOT)
    if target == "aarch64-linux-android":
        configure_android()
    subprocess.run(cargo("clippy", target, "--", "-D", "warnings"), check=True)
    messages = subprocess.check_output(cargo("build", target, "--message-format=json-render-diagnostics"),
                                       encoding="utf-8")
    sizes = archive_sizes(messages, target)
    print(json.dumps({"target": target, "release_rlib_bytes": sizes}, sort_keys=True), flush=True)
    if "GITHUB_STEP_SUMMARY" in os.environ:
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
            print(f"### {target} release archives (bytes)\n", file=summary)
            for name, size in sorted(sizes.items()):
                print(f"- `{name}` {size}", file=summary)
    if options.exercise:
        run_fixture(target)


if __name__ == "__main__":
    check()
