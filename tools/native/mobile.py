"""Link and inspect the opt-in managed library for one arm64 target."""

import argparse
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from check import capture, run
from sources import ROOT, require
from verify import verify


APPLE = {"aarch64-apple-ios": "IOS", "aarch64-apple-ios-sim": "IOSSIMULATOR"}
ANDROID = "aarch64-linux-android"
EXPORTS = tuple("uniffi_ito_profile_fn_" + name for name in (
    "constructor_managedprofile_create", "constructor_managedprofile_open",
    "method_managedprofile_shutdown", "method_profileclient_add", "func_info"))


def check_exports(report: str, apple: bool):
    names = [row.split()[-1] for row in report.splitlines() if row.strip()]
    for name in EXPORTS:
        require(names.count(("_" if apple else "") + name) == 1, f"missing or repeated {name}")


def check_apple(report: str, platform: str):
    fields = [line.split() for line in report.splitlines() if line.strip()]
    require([row[1:] for row in fields if row[0] == "platform"] == [[platform]],
            "different Apple platform")
    require([row[1:] for row in fields if row[0] == "minos"] == [["15.0"]],
            "inconsistent iOS deployment target")


def check_android(report: str):
    fields = [line.split() for line in report.splitlines() if line.strip()]
    require(["Machine:", "AArch64"] in fields, "wrong Android architecture")
    alignments = [int(row[-1], 0) for row in fields if row[0] == "LOAD"]
    require(alignments and min(alignments) >= 16384, "small Android load alignment")
    libraries = {row[-1] for row in fields if "(NEEDED)" in row}
    require("[libc.so]" in libraries and "[libc++_shared.so]" not in libraries,
            "expected Android libc and a static C++ runtime")


def configure_android():
    require(sys.platform in ("linux", "darwin"), "Android requires the Linux or macOS NDK")
    require("ANDROID_NDK_HOME" in os.environ, "set ANDROID_NDK_HOME to NDK r27c")
    sys.path.insert(0, str(ROOT / "tools/network"))
    from platforms import configure_android as configure
    configure()
    return Path(os.environ["CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER"]).parent


def build(target: str, exercise: bool):
    if exercise:
        require(target == "aarch64-apple-ios-sim", "exercise requires the iOS simulator")
    if target in APPLE:
        require(sys.platform == "darwin", "Apple targets require Xcode")
        os.environ["IPHONEOS_DEPLOYMENT_TARGET"] = "15.0"
    else:
        tools = configure_android()
    verify()
    output = ROOT / "target" / "mobile" / target
    os.environ.update(CARGO_NET_OFFLINE="true", CARGO_TARGET_DIR=str(output), ITO_LT_SANITIZER="")
    os.environ.setdefault("CARGO_BUILD_JOBS", "4")
    run("cargo", "build", "--offline", "--locked", "--target", target, "--features", "bindings",
        "-p", "ito-ffi", "--lib")
    directory = output / target / "debug"
    archive = directory / "libito_ffi.a"
    require(archive.stat().st_size > 0, "empty static archive")
    if target in APPLE:
        shared = str(directory / "libito_ffi.dylib")
        require(capture("xcrun", "lipo", "-archs", shared).strip() == "arm64",
                "unexpected architecture")
        check_apple(capture("xcrun", "vtool", "-show-build", shared), APPLE[target])
        check_exports(capture("xcrun", "nm", "-gU", shared), True)
    else:
        shared = str(directory / "libito_ffi.so")
        check_android(capture(str(tools / "llvm-readelf"), "-hldW", shared))
        check_exports(capture(str(tools / "llvm-nm"), "-D", "--defined-only", shared), False)
    print(f"PASS: {target}, managed symbols and platform checks", flush=True)
    if exercise:
        import mobile_ios
        with tempfile.TemporaryDirectory(dir=output) as scratch:
            run("cargo", "run", "--offline", "--locked", "-p", "ito-uniffi",
                "--features", "generate", "--bin", "ito-bindgen", "--", "generate",
                "--no-format", "--language", "swift", "--out-dir", scratch, shared)
            mobile_ios.exercise(archive, Path(scratch))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", choices=[*APPLE, ANDROID])
    parser.add_argument("--exercise", action="store_true")
    args = parser.parse_args()
    try:
        build(args.target, args.exercise)
    except (ValueError, RuntimeError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(f"FAIL: {error}")
