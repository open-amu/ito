"""Label outgoing disk reads and stop receiving at the managed disk watermark.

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


def received(source: bytes) -> bytes:
    header = b'#include "libtorrent/disk_interface.hpp"'
    reserve = b"if (m_recv_buffer.capacity() < 100"
    quota = b"request_bandwidth(download_channel, buffer_size);"
    arm = b"if (m_channel_state[download_channel] & peer_info::bw_network) return;"
    grow = b"if (grow_buffer)"
    start = (b"bool const prev_choked = m_peer_choked;\n\t\tint bytes = int(bytes_transferred);"
             b"\n\t\tint sub_transferred = 0;\n\t\tdo {")
    advance = b"sub_transferred = m_recv_buffer.advance_pos(bytes);"
    end = b"m_recv_buffer.normalize(force_shrink);"
    sites = (header, reserve, arm, grow, start, advance, end)
    require(all(source.count(site) == 1 for site in sites)
            and list(map(source.index, sites)) == sorted(map(source.index, sites))
            and source.count(quota) == 2
            and source.index(reserve) < source.index(quota) < source.index(arm)
            and source.index(grow) < source.rindex(quota) < source.index(start)
            and b"ito_receive" not in source, "unexpected peer receive sites")
    # The same gate covers the next async read, an optional immediate read
    # and each message of an already completed receive. Leave bw_network set
    # while paused mid-buffer, so neither quota nor callbacks can overwrite it.
    pause = b"""
        auto* const pressure = dynamic_cast<::ito::native::disk::Receive*>(&m_disk_thread);
        if (pressure && pressure->blocked())
        {
            if (!pressure->ito_pause(self(), 0, false, [](disk_observer& observer, int, bool) {
                auto& peer = static_cast<peer_connection&>(observer);
                if (!peer.is_disconnecting()) peer.wrap(&peer_connection::setup_receive);
            })) disconnect(errors::no_memory, operation_t::file_write);
            return;
        }"""
    resume = b"""ito_receive(int(bytes_transferred), m_peer_choked);
    }

    void peer_connection::ito_receive(int bytes, bool const prev_choked)
    {
        TORRENT_ASSERT(is_single_thread());
        TORRENT_ASSERT(m_channel_state[download_channel] & peer_info::bw_network);
        auto* const pressure = dynamic_cast<::ito::native::disk::Receive*>(&m_disk_thread);
        error_code const error{};
        int sub_transferred = 0;
        do {
            if (pressure && pressure->blocked())
            {
                if (!pressure->ito_pause(self(), bytes, prev_choked,
                    [](disk_observer& observer, int remaining, bool choked) {
                        auto& peer = static_cast<peer_connection&>(observer);
                        if (peer.is_disconnecting()) return;
                        cork guard(peer);
                        peer.wrap(&peer_connection::ito_receive, remaining, choked);
                    })) disconnect(errors::no_memory, operation_t::file_write);
                return;
            }"""
    # A write callback can re-enter setup_receive between messages. Both
    # reserve and wanted_transfer require the normalized buffer. The input
    # may also be parked before the first message, with a zero start offset.
    return (source.replace(header, header + b'\n#include "ito_receive.hpp"')
            .replace(reserve, b"if (!m_recv_buffer.pos_at_end()) return;\n\t\t" + reserve)
            .replace(arm, arm + pause)
            .replace(grow, b"auto* const disk = dynamic_cast<::ito::native::disk::Receive*>(&m_disk_thread);"
                           b"\n\t\tif (grow_buffer && (!disk || !disk->blocked()))")
            .replace(start, resume))


def tagged(source: bytes) -> bytes:
    source = received(source)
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
