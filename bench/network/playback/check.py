"""Measure host playback with actual file pins, encrypted peers and a controlled upload quota."""

import argparse
import json
import platform
import subprocess
import sys
import tempfile
from pathlib import Path

from process import DIGEST, MIB, ProtocolError, SenderFailed, trial
from report import Evidence


def emit(data):
    print(json.dumps(data), flush=True)


def check():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--rounds", type=int, default=100)
    rounds = parser.parse_args().rounds
    if not 1 <= rounds <= 1000:
        parser.error("rounds must be in 1..1000")
    emit(dict(machine=platform.machine(), system=platform.system(), protocol="v1/TCP/pe_forced",
              source_sha256=DIGEST, download_limit_mib_s=16, upload_limit_mib_s=4,
              rounds=rounds, percentile="nearest-rank", diagnostic_only=True))
    failed_small_seed = False
    for i, width in enumerate((16384, MIB, 4 * MIB)):
        for mode in (("off", "seed") if i % 2 == 0 else ("seed", "off")):
            context = dict(piece_bytes=width, mode=mode)
            report = Evidence(width, mode, rounds)
            try:
                with tempfile.TemporaryDirectory(prefix="ito-playback-") as directory:
                    for tag, *fields in trial(Path(directory), width, mode, rounds):
                        emit(dict(context, event=tag, **report.event(tag, fields)))
                for result in report.summaries():
                    emit(dict(context, event="summary", **result))
            except Exception as error:
                emit(dict(context, failed=True))
                # A Windows sender can fail its overlap assertion before the first
                # download record. Keep that failure independent of the larger pairs.
                if (sys.platform == "win32" and width == 16384 and mode == "seed"
                        and isinstance(error, SenderFailed) and not report.events):
                    failed_small_seed = True
                    continue
                raise
    if failed_small_seed:
        raise ProtocolError("16 KiB playback sender failed with uploads enabled")


if __name__ == "__main__":
    try:
        check()
    except ProtocolError as error:
        sys.exit(f"FAIL: {error}")
    except (OSError, ValueError, KeyError, subprocess.SubprocessError):
        sys.exit("FAIL: playback process or measurement failed")
