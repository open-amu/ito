"""Build and isolate a driver-free host for the native restart contract."""

import json
import os
import shutil
import subprocess
import tempfile
from contextlib import contextmanager
from pathlib import Path

from sources import require


def fixture(messages: list[dict], profile: Path) -> Path:
    """Reject a native dependency even if the executable declares no features."""
    products = [item for item in messages if item["reason"] == "compiler-artifact"]
    binaries = [item for item in products if item["target"]["name"] == "restart_fixture"
                and item["target"]["kind"] == ["bin"]]
    require(len(binaries) == 1 and binaries[0]["features"] == [],
            "expected exactly one driver-free restart host")
    require(not any(item["target"]["name"] in {"ito_lt_sys", "ito_libtorrent"}
                    for item in products), "native dependency in driver-free host")
    executable = Path(binaries[0]["executable"]).resolve(strict=True)
    name = "restart_fixture.exe" if os.name == "nt" else "restart_fixture"
    require(executable == profile.resolve(strict=True) / name,
            "restart host outside the requested profile")
    return executable


@contextmanager
def driver_free_host(host: str, release: bool):
    """Reuse Cargo dependencies but preserve the binary before rebuilding with native."""
    flags = ["--release"] if release else []
    report = subprocess.check_output([
        "cargo", "build", "--locked", "--offline", "--target", host, "--no-default-features",
        "--manifest-path", "tests/Cargo.toml", "--bin", "restart_fixture", *flags,
        "--message-format=json-render-diagnostics",
    ], text=True)
    output = Path(os.environ["CARGO_TARGET_DIR"])
    profile = output / host / ("release" if release else "debug")
    binary = fixture([json.loads(line) for line in report.splitlines()], profile)
    # Test data may be on a noexec mount. Keep executables in the build tree.
    with tempfile.TemporaryDirectory(dir=output) as workspace:
        local = shutil.copy2(binary, Path(workspace) / binary.name)
        old = os.environ.get("ITO_WITHOUT_DRIVER")
        os.environ["ITO_WITHOUT_DRIVER"] = str(local)
        try:
            yield
        finally:
            if old is None:
                os.environ.pop("ITO_WITHOUT_DRIVER", None)
            else:
                os.environ["ITO_WITHOUT_DRIVER"] = old
