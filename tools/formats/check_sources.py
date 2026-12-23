"""Prevent a new admission policy from silently changing old source archives."""

import hashlib
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
FROZEN = {
    "v1": "8733624b3da23191bf7bface896caaa73a40bca68b47d7f236945edccbbb07cf",
}


def check(folder: Path) -> None:
    for version, expected in FROZEN.items():
        path = folder / f"{version}.rs"
        source = path.read_bytes().replace(b"\r\n", b"\n")
        if path.is_symlink() or hashlib.sha256(source).hexdigest() != expected:
            raise ValueError(f"{version} endpoint grammar changed, add a new format")


if __name__ == "__main__":
    try:
        check(ROOT / "crates/ito-ports/src/sources/endpoint")
    except (OSError, ValueError) as error:
        raise SystemExit(f"FAIL: {error}") from error
    print("PASS: frozen source grammars")
