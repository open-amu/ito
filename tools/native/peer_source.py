"""Label outgoing disk reads at the only peer call site in pinned libtorrent.

Upstream gives playback and peers identical async_read flags. The bridge
import audit excludes smart_ban, which also requests force_copy reads.
A locally cancelled peer request is a protocol rejection. No upstream
checkout is modified, even temporarily.
"""

from pathlib import Path
import sys

from sources import BRIDGE, ROOT, require

ORIGINAL = ROOT / BRIDGE / "vendor/libtorrent/src/peer_connection.cpp"
GENERATED = "ito_peer_connection.cpp"


def tagged(source: bytes) -> bytes:
    read = b"m_disk_thread.async_read(t->storage(), r"
    failure = b"write_dont_have(r.piece);"
    require(source.count(read) == source.count(failure) == 1,
            "unexpected peer disk read sites")
    return (source.replace(read, b"flags |= disk_interface::force_copy;\n\t\t\t\t" + read)
            .replace(failure,
                     b"if (error.ec == boost::asio::error::operation_aborted)\n"
                     b"\t\t\t{\n\t\t\t\tif (!m_disconnecting) write_reject_request(r);\n"
                     b"\t\t\t\treturn;\n\t\t\t}\n\t\t\t" + failure))


def verify_copy(output: Path, source: bytes) -> None:
    require(not output.is_symlink() and output.read_bytes() == tagged(source),
            "modified peer disk read adapter")


if __name__ == "__main__":
    output = Path(sys.argv[1]) / GENERATED
    body = tagged(ORIGINAL.read_bytes())
    require(not output.is_symlink(), "unexpected peer output link")
    if not output.exists() or output.read_bytes() != body:
        temporary = output.with_suffix(".new")
        with temporary.open("xb") as stream:
            stream.write(body)
        temporary.replace(output)
