"""Dispatch local and CI checks with the interpreter that opened this entry."""

import os
from pathlib import Path
import subprocess
import sys

from style.check_ignored import ignored_tests

ROOT = Path(__file__).resolve().parents[1]
COMMANDS = {
    "file-reopen": ("-m", "bench.file_io.reopen"),
    "baseline": ("-m", "bench.baseline.run"),
    "native": ("tools/native/check.py",),
    "bindings": ("tools/native/bindings.py",),
    "mobile": ("tools/native/mobile.py",),
    "network": ("tools/native/network.py",),
    "platform": ("tools/network/platforms.py",),
    "windows-writeback": ("-m", "bench.file_io.stalls"),
    "windows-io": ("-m", "bench.file_io.diagnostic"),
    "windows-files": ("tools/windows/contracts.py",),
    "windows-volume": ("tools/windows/volume.py",),
}
WINDOWS_TARGET = "x86_64-pc-windows-msvc"


def run(*command, **options):
    subprocess.run(command, cwd=ROOT, check=True, **options)


def python(*args):
    run(sys.executable, "-B", *args)


def tool_tests():
    python("tools/style/test_style.py")
    python("tools/documents/test_documents.py")
    # Several fixtures import their own check.py. Keep each import cache private.
    suites = ["tools/ci", "tools/native", "tools/network", "bench/baseline"]
    suites.extend(path.relative_to(ROOT).as_posix()
                  for path in sorted((ROOT / "bench/network").iterdir())
                  if path.is_dir() and not path.name.startswith(".") and path.name != "__pycache__")
    for suite in suites:
        python("-m", "unittest", "discover", "-s", suite)
    python("tools/migrations/test_migrations.py")
    python("tools/architecture/test_cargo.py")


def architecture():
    metadata = ROOT / "target/ci/metadata.json"
    metadata.parent.mkdir(parents=True, exist_ok=True)
    with metadata.open("wb") as output:
        run("cargo", "metadata", "--locked", "--format-version", "1", "--all-features",
            stdout=output)
    python("tools/architecture/check_arch.py", "--metadata", str(metadata))
    python("tools/architecture/check_arch.py", "--self-test")


def rust(selection, *, contracts=False):
    manifest = ("--manifest-path", "tests/Cargo.toml") if contracts else ()
    run("cargo", "fmt", *manifest, "--all", "--", "--check")
    run("cargo", "clippy", *manifest, *selection, "--locked", "--all-targets", "--", "-D", "warnings")
    run("cargo", "test", *manifest, *selection, "--locked")
    if not contracts:
        run("cargo", "doc", *selection, "--locked", "--no-deps",
            env={**os.environ, "RUSTDOCFLAGS": "-D warnings"})


def windows_rust(*, contracts):
    # Cargo's default members exclude the native bridge and driver.
    path = "tests/Cargo.toml" if contracts else "Cargo.toml"
    selection = ["--target", WINDOWS_TARGET]
    print("Windows core:", path, flush=True)
    rust(selection, contracts=contracts)
    ignored = ignored_tests(ROOT / path, selection)
    if ignored:
        raise ValueError(f"ignored Windows tests in {path}: " + ", ".join(ignored))


def core(*, windows, suite=None):
    if windows:
        host = subprocess.check_output(["rustc", "-vV"], cwd=ROOT, encoding="utf-8")
        if f"host: {WINDOWS_TARGET}" not in host.splitlines():
            raise ValueError(f"Windows core requires {WINDOWS_TARGET}")
        if suite == "contracts":
            windows_rust(contracts=True)
            return
    python("tools/test_check.py")
    python("tools/windows/test_volume.py")
    python("tools/windows/test_contracts.py")
    python("tools/windows/test_native_cache.py")
    python("-m", "unittest", "discover", "-s", "bench/file_io")
    python("tools/style/check_style.py")
    python("tools/documents/check_documents.py")
    python("tools/formats/check_sources.py")
    python("tools/migrations/check_migrations.py")
    architecture()
    if windows:
        python("tools/style/test_style.py")
        for name in ("throughput", "playback"):
            python("-m", "unittest", "discover", "-s", "bench/network/" + name)
        for name in ("network", "linkage"):
            python("-m", "unittest", "discover", "-s", "tools/native", "-p", f"test_{name}.py")
        windows_rust(contracts=False)
        if suite is None:
            windows_rust(contracts=True)
    else:
        tool_tests()
        rust(["--workspace"])
        rust(["--workspace"], contracts=True)


def main(args):
    if not args:
        core(windows=sys.platform == "win32")
        return 0
    if args[0] == "windows-core":
        if sys.platform != "win32" or len(args) != 2 or args[1] not in ("workspace", "contracts"):
            print("usage: tools/check.py windows-core {workspace|contracts}", file=sys.stderr)
            return 2
        core(windows=True, suite=args[1])
        return 0
    command = COMMANDS.get(args[0])
    if command is None:
        choices = "|".join(COMMANDS)
        print(f"usage: tools/check.py [{{{choices}}} ...]", file=sys.stderr)
        return 2
    argv = [sys.executable, "-B", *command, *args[1:]]
    if sys.platform != "win32":
        sys.stdout.flush()
        sys.stderr.flush()
        os.chdir(ROOT)
        os.execv(sys.executable, argv)

    child = subprocess.Popen(argv, cwd=ROOT)
    while True:
        try:
            return child.wait()
        except KeyboardInterrupt:
            # The tool also receives Ctrl-C and owns its cleanup.
            continue


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except subprocess.CalledProcessError as error:
        sys.exit(error.returncode if error.returncode >= 0 else 128 - error.returncode)
    except (OSError, ValueError) as error:
        sys.exit(f"FAIL: {error}")
