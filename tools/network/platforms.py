"""Build real target libraries and optionally exercise isolated system vaults."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[2]
TARGETS = {
    "aarch64-apple-darwin": "darwin",
    "aarch64-apple-ios": "darwin",
    "aarch64-apple-ios-sim": "darwin",
    "x86_64-unknown-linux-gnu": "linux",
    "x86_64-pc-windows-msvc": "win32",
    "aarch64-linux-android": "linux",
}
LIBRARIES = {"ito_credentials", "ito_tracker", "rustls", "rustls_platform_verifier", "ring"}


def cargo(command, target, *extra):
    base = ["cargo", command, "--locked", "--release", "--target", target,
            "-p", "ito-tracker", "-p", "ito-credentials", "--features", "system-store"]
    return base + list(extra)


def archive_sizes(messages, target):
    sizes = {}
    for line in messages.splitlines():
        message = json.loads(line)
        if message["reason"] != "compiler-artifact":
            continue
        name = message["target"]["name"]
        if name not in LIBRARIES:
            continue
        for value in message["filenames"]:
            path = Path(value)
            if path.suffix != ".rlib":
                continue
            if target not in path.parts or name in sizes:
                raise RuntimeError("wrong target or ambiguous library")
            sizes[name] = path.stat().st_size
    if sizes.keys() != LIBRARIES or not all(sizes.values()):
        raise RuntimeError("expected TLS and system vault archives were not built")
    return sizes


def configure_android():
    ndk = Path(os.environ["ANDROID_NDK_HOME"]) / "toolchains/llvm/prebuilt/linux-x86_64/bin"
    for key, name in [("CC", "aarch64-linux-android24-clang"), ("AR", "llvm-ar")]:
        path = ndk / name
        if not path.is_file():
            raise RuntimeError("Android NDK is required")
        os.environ[key + "_aarch64_linux_android"] = str(path)
    os.environ["CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER"] = os.environ["CC_aarch64_linux_android"]


def run_fixture(target):
    if target == "aarch64-apple-darwin":
        subprocess.run(["cargo", "test", "-p", "ito-credentials", "--locked", "--release",
                        "--target", target, "--features", "system-store", "macos::tests::"], check=True)
        return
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
         "--message-format=json-render-diagnostics", *extra], text=True)
    messages = [json.loads(line) for line in built.splitlines()]
    binary, = [Path(item["executable"]) for item in messages if item.get("executable")
               and item["target"]["name"] == "system_store_probe"]
    fixture.check(binary)


def check():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("target", choices=TARGETS)
    parser.add_argument("--exercise", action="store_true", help="Opt in to disposable system store tests")
    options = parser.parse_args()
    target = options.target
    if sys.platform != TARGETS[target]:
        parser.error("use the target's native toolchain runner")
    os.chdir(ROOT)
    if target == "aarch64-linux-android":
        configure_android()
    subprocess.run(cargo("clippy", target, "--", "-D", "warnings"), check=True)
    messages = subprocess.check_output(cargo("build", target, "--message-format=json-render-diagnostics"),
                                       text=True)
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
