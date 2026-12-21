"""Run the pinned loopback discovery experiment outside the managed bridge."""
import argparse
import hashlib
import json
import os
import shlex
import subprocess
import sys
from pathlib import Path

import egress

HERE = Path(__file__).resolve().parent
TOOLS = HERE.parents[3] / "tools/native"
sys.path.insert(0, str(TOOLS))
from compilation import check_flags
from linkage import definitions, inspect
from sources import CACHE, ROOT, load, require
from verify import verify


VARIANTS = {
    "discovery_control": (["-DITO_DISCOVERY_CONTROL=1"], "original_exit", "original_listener"),
    "discovery_filtered": ([], "checked_exit", "original_listener"),
    "discovery_udp": (["-DITO_DISCOVERY_UDP_ONLY=1"], "checked_exit", "udp_listener"),
}


def audit(build: Path, sanitizer: str) -> None:
    """Require exactly the requested replacements in the actual compile tree."""
    commands = json.loads((build / "compile_commands.json").read_text(encoding="utf-8"))
    boost = (CACHE / load()["boost"]["directory"]).resolve()
    required = {"original_exit": build / egress.CONTROL, "checked_exit": build / egress.GENERATED,
                "original_listener": egress.LISTENER, "udp_listener": build / egress.UDP_ONLY}
    required.update({variant: HERE / "discovery.cpp" for variant in VARIANTS})
    for entry in commands:
        source = Path(entry["file"]).resolve()
        flags = shlex.split(entry["command"])
        owned = source == HERE / "discovery.cpp"
        check_flags(entry["command"], boost, sanitizer, cpp=True, owned=owned, discovery=True)
        target = Path(flags[flags.index("-o") + 1]).parts
        name = target[target.index("CMakeFiles") + 1].removesuffix(".dir")
        if name != "torrent-rasterbar":
            require(source == required.pop(name, None), "mismatched discovery object")
            if owned:
                actual = [f for f in flags if f.startswith("-DITO_DISCOVERY_")]
                require(actual == VARIANTS[name][0], "wrong discovery variant")
        else:
            require(source.is_relative_to(egress.LISTENER.parents[1])
                    and source not in (egress.SOURCE, egress.LISTENER),
                    "unexpected discovery archive source")
    require(not required, "missing discovery target or checked substitution")
    egress.verify(build)
    print(f"PASS: checked {len(commands)} discovery compile commands", flush=True)


def check_inputs(binary: Path) -> None:
    _, sender, listener = VARIANTS[binary.name]
    link = binary.parent / "CMakeFiles" / (binary.name + ".dir") / "link.txt"
    units = [Path(arg).parts[1] for arg in shlex.split(link.read_text())
             if arg.startswith("CMakeFiles/") and arg.endswith(".o")]
    require(sorted(units) == sorted(key + ".dir" for key in (binary.name, sender, listener)),
            "unexpected discovery link input")


def check_binary(binary: Path, sanitizer: str) -> None:
    options = ["--sanitizer", sanitizer] if sanitizer else []
    subprocess.run([sys.executable, "-B", str(TOOLS / "linkage.py"), "--peer", *options,
                    str(binary)], check=True)
    functions = definitions(inspect("nm", "-C", str(binary)))
    for symbol in ("dht::dht_tracker::send_packet", "session_handle::dht_get_peers",
                   "session_handle::dht_announce"):
        require(any(name.startswith("libtorrent::" + symbol + "(") for name in functions),
                "missing discovery symbol: " + symbol)


def check(sanitizer: str) -> None:
    for name in ("CMAKE_PREFIX_PATH", "CMAKE_TOOLCHAIN_FILE", "CMAKE_PROJECT_INCLUDE",
                 "CFLAGS", "CXXFLAGS", "CPATH", "CPLUS_INCLUDE_PATH", "C_INCLUDE_PATH", "LDFLAGS"):
        os.environ.pop(name, None)
    verify()
    subprocess.run([sys.executable, "-B", "-m", "unittest", "discover", "-s", str(HERE)],
                   check=True)
    # CMake caches CC and CXX when the build tree is first configured.
    build = ROOT / "target/discovery" / (sanitizer or "plain")
    compilers = [os.environ.get(key) for key in ("CC", "CXX")]
    if any(compilers):
        build /= hashlib.sha256(json.dumps(compilers).encode()).hexdigest()[:16]
    jobs = os.environ.get("CARGO_BUILD_JOBS", "2" if sanitizer else "4")
    subprocess.run(["cmake", "-S", str(HERE), "-B", str(build), "-G", "Unix Makefiles",
                    "-DCMAKE_BUILD_TYPE=Release", "-DITO_SANITIZER=" + sanitizer], check=True)
    audit(build, sanitizer)
    subprocess.run(["cmake", "--build", str(build), "--target", "probe_discovery",
                    "--parallel", jobs], check=True)
    for name in VARIANTS:
        binary = build / name
        check_inputs(binary)
        check_binary(binary, sanitizer)
        subprocess.run([str(binary)], check=True, timeout=45)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sanitizer", choices=("address", "undefined"), default="")
    try:
        check(parser.parse_args().sanitizer)
    except (OSError, ValueError, subprocess.SubprocessError) as failure:
        sys.exit(f"FAIL: {failure}")
