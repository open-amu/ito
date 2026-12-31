"""Prove DHT and receive-only PEX against peers in a sealed namespace."""

from pathlib import Path
import os
import subprocess

from check import archive
from linkage import check_linkage, definitions, inspect
from sources import require
from wan_isolation import DHT_ADDRESS, IPV6_ADDRESSES, verify_target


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
    check_pex(symbols)
    return path


def check_pex(symbols: str) -> None:
    names = definitions(symbols)
    require(names["ito_lt_torrent_poll_pex"] == names["ito_lt_torrent_connect_peers"]
            == names["ito_lt_torrent_discard_candidates"] == 1,
            "missing or duplicate PEX admission boundary")


def exercise(binary: Path) -> None:
    verify_target(DHT_ADDRESS)
    verify_target(IPV6_ADDRESSES[0])
    env = dict(os.environ, ITO_ISOLATED_WAN="1")
    result = subprocess.run([str(binary)], env=env, timeout=45, umask=0o077,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    require(result.returncode == 0 and result.stdout.count(b"PASS: isolated UDP bootstrap") == 1
            and result.stdout.count(b"PASS: isolated IPv4 and IPv6 DHT routing tables") == 1
            and result.stdout.count(b"PASS: isolated PEX negotiation and explicit admission") == 1,
            "controlled discovery failed")
    verify_target(DHT_ADDRESS)
    verify_target(IPV6_ADDRESSES[0])
    print("PASS: isolated IPv4 and IPv6 DHT queries, filtering, revocation and loss", flush=True)
    print("PASS: isolated PEX negotiation, explicit dial and revocation", flush=True)
