"""Disable unsolicited holepunch routing in the pinned peer protocol.

The upstream dispatcher handles these messages before our extension, so
its built-in path must be closed separately from receive-only peer exchange.
"""

from pathlib import Path
import sys

from sources import BRIDGE, ROOT, require

ORIGINAL = ROOT / BRIDGE / "vendor/libtorrent/src/bt_peer_connection.cpp"
GENERATED = "ito_bt_peer_connection.cpp"


def restricted(source: bytes) -> bytes:
    advertise = b'm["ut_holepunch"] = holepunch_msg;'
    negotiate = b'm_holepunch_id = std::uint8_t(m.dict_find_int_value("ut_holepunch", 0));'
    dispatch = b"on_holepunch();"
    require(source.count(b'"ut_holepunch"') == source.count(b"on_holepunch()") == 2
            and all(source.count(site) == 1 for site in (advertise, negotiate, dispatch)),
            "unexpected built-in holepunch handling")
    return (source.replace(advertise, b"// No holepunch advertisement.")
            .replace(negotiate, b"m_holepunch_id = 0;")
            .replace(dispatch, b"// Never import or forward a routed endpoint."))


def verify_copy(output: Path) -> None:
    require(not output.is_symlink() and output.read_bytes() == restricted(ORIGINAL.read_bytes()),
            "modified peer protocol adapter")


if __name__ == "__main__":
    output = Path(sys.argv[1]) / GENERATED
    body = restricted(ORIGINAL.read_bytes())
    require(not output.is_symlink(), "unexpected peer protocol output link")
    if not output.exists() or output.read_bytes() != body:
        temporary = output.with_suffix(".new")
        with temporary.open("xb") as stream:
            stream.write(body)
        temporary.replace(output)
