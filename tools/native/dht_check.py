"""Prove the production DHT sender against local UDP peers in a sealed namespace."""

from pathlib import Path
import os
import subprocess

from check import archive
from linkage import check_linkage, inspect
from sources import require
from wan_isolation import DHT_ADDRESS, verify_target


def executable(messages: list[dict], build: Path) -> Path:
    products = [item for item in messages if item["reason"] == "compiler-artifact"
                and item["target"]["kind"] == ["example"] and item["target"]["name"] == "discovery"]
    require(len(products) == 1 and products[0]["features"] == ["native"],
            "missing native discovery example")
    product = products[0]
    require(archive(messages, product["package_id"]) == build,
            "discovery did not use the audited native archive")
    path = Path(product["executable"]).resolve(strict=True)
    libraries = inspect("readelf", "--wide", "--program-headers", "--dynamic", str(path))
    symbols = inspect("nm", "-C", str(path))
    check_linkage("linux", libraries, symbols, discovery=True)
    return path


def exercise(binary: Path) -> None:
    verify_target(DHT_ADDRESS)
    env = dict(os.environ, ITO_ISOLATED_WAN="1")
    result = subprocess.run([str(binary)], env=env, timeout=45, umask=0o077,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    require(result.returncode == 0 and result.stdout.count(b"PASS: isolated UDP bootstrap") == 1,
            "controlled discovery failed")
    verify_target(DHT_ADDRESS)
    print("PASS: isolated DHT queries, listen port, filtering, revocation and loss", flush=True)
