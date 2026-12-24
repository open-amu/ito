"""Pin both the 64 MiB media and the independently generated metainfo."""

import hashlib
import re


MIB = 1 << 20
LENGTH = 64 * MIB
MEDIA = "c5e19be61c942bcfb84436bbf6875e89a99033d2f82cd8bc9db23a441355ded8"
META = {
    (16384, "v1"): "196d7833258a34a1cdf00d800f4fd47c38a416a0d87c5c62a5998ee2119ba106",
    (16384, "v2"): "efae00bf1d3e87765732735de04eb4f0cacd4bf2248ca29fd7e4a0c1e80c30d8",
    (16384, "hybrid"): "94ebd2300a5f8e1700a767b6c687a1a89b18423a8300900d4a4795fa53ae6ffa",
    (MIB, "v1"): "8ea253a42fddd737ecf99d129c42c303075eef2cb6fdc0aefa18a8860de53b46",
    (MIB, "v2"): "1cf9813f6283fda71ad6ad1b9d8589397a0048baadb1b84ca932ca84f5342bcd",
    (MIB, "hybrid"): "f34eba255a93cd919e45384d1557db8cc9118196d48b7a787ab076c7c0a17c06",
    (4*MIB, "v1"): "228457d13569b4117578efc9060c7e9f09b85627233fc75937ff78206bdb27f1",
    (4*MIB, "v2"): "ae8c6c3a1c728f16a4f2c336547ed7850d0180c1d436a0932e926ff57ac74ce1",
    (4*MIB, "hybrid"): "f6ab948a7ede4f05518bbff7bf7d2b6350467d19dc7812eab1f10f3477b71277",
}


def verify(path, digest, limit=LENGTH):
    if path.is_symlink() or not path.is_file() or path.stat().st_size > limit:
        raise ValueError("invalid playback fixture")
    result = hashlib.sha256()
    with path.open("rb") as stream:
        while block := stream.read(MIB):
            result.update(block)
    if result.hexdigest() != digest:
        raise ValueError("playback digest mismatch")


def source(line, protocol):
    v1 = r"xt=urn:btih:[a-fA-F0-9]{40}"
    v2 = r"xt=urn:btmh:1220[a-fA-F0-9]{64}"
    topic = {"v1": v1, "v2": v2, "hybrid": v1 + "&" + v2}[protocol]
    match = re.fullmatch(r"source ([1-9][0-9]{0,4}) (magnet:\?" + topic + ")", line)
    if not match or int(match[1]) > 65535:
        raise ValueError("invalid playback source")
    return match[1], match[2]
