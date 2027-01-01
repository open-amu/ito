"""Compile the generated Kotlin and Swift interfaces from a single native build."""

import argparse
import hashlib
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from check import prepare, run
from sources import require


METHODS = ("info", "create", "open", "client", "profileId", "setTaskLimit", "revoke",
           "shutdown", "parse", "add", "pause", "resume", "remove", "files", "select",
           "recheck", "configureSharing", "networkSettings", "configureNetwork")
JNA_SHA256 = "260c4b1e22b1db9e110ee441c4f13ce115f841fa48c41d78750986214b395557"


def verify_sources(root: Path) -> tuple[Path, Path]:
    swift = root / "ito_profile.swift"
    kotlin = root / "uniffi/ito_profile/ito_profile.kt"
    for path, token in ((swift, "func"), (kotlin, "fun")):
        source = path.read_text(encoding="utf-8")
        methods = set(re.findall(rf"\b{token}\s+`?(\w+)`?\(", source))
        missing = set(METHODS) - methods
        require(not missing, f"missing {path.suffix} methods: {sorted(missing)}")
    return swift, kotlin


def compile_sources(root: Path, jna: Path):
    swift, kotlin = verify_sources(root)
    swift_object = root / "profile.o"
    jar = root / "profile.jar"
    run("swiftc", "-parse-as-library", "-module-name", "ItoProfile",
        "-Xcc", f"-fmodule-map-file={root / 'ito_profileFFI.modulemap'}",
        "-module-cache-path", str(root / "module-cache"),
        "-emit-object", str(swift), "-o", str(swift_object))
    run(os.getenv("KOTLINC", "kotlinc"), str(kotlin), "-classpath", str(jna), "-d", str(jar))
    for output in (swift_object, jar):
        size = output.stat().st_size
        require(size > 0, "empty compiler output")
        print(f"PASS: {output.name}, {size} bytes")


def check():
    require(sys.platform == "darwin", "build Swift and Kotlin together on macOS")
    require("JNA" in os.environ, "set JNA to the JNA 5.18.1 jar")
    jna = Path(os.environ["JNA"]).resolve(strict=True)
    with jna.open("rb") as saved:
        require(hashlib.sha256(saved.read()).hexdigest() == JNA_SHA256, "expected JNA 5.18.1")
    host = prepare(False, "")
    output = Path(os.environ["CARGO_TARGET_DIR"])
    common = ["--locked", "--offline", "--target", host, "--features", "bindings"]
    run("cargo", "test", *common, "-p", "ito-profile", "--lib", "--", "bindings::tests::")
    run("cargo", "build", *common, "-p", "ito-ffi", "--lib")
    library = output / host / "debug/libito_ffi.dylib"
    with tempfile.TemporaryDirectory(dir=output) as fresh:
        run("cargo", "run", "--offline", "--locked", "-p", "ito-uniffi",
            "--features", "generate", "--bin", "ito-bindgen", "--", "generate",
            "--no-format", "--language", "kotlin", "--language", "swift",
            "--out-dir", fresh, str(library))
        compile_sources(Path(fresh), jna)


if __name__ == "__main__":
    argparse.ArgumentParser(description=__doc__).parse_args()
    try:
        check()
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(f"FAIL: {error}")
