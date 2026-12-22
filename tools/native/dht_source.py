"""Guard every KRPC send and honor the TCP listener setting in the pinned build tree."""

from pathlib import Path
import sys

from sources import BRIDGE, ROOT, require

SOURCE = ROOT / BRIDGE / "vendor/libtorrent/src"
TRACKER = SOURCE / "kademlia/dht_tracker.cpp"
LISTENER = SOURCE / "session_impl.cpp"
GUARDED = "ito_dht_tracker.cpp"
SOCKETS = "ito_session_impl.cpp"
ORIGINALS = {GUARDED: TRACKER, SOCKETS: LISTENER}


def filtered(source: bytes) -> bytes:
    header = b'#include "libtorrent/kademlia/dht_tracker.hpp"'
    signature = (b"bool dht_tracker::send_packet(aux::listen_socket_handle const& s, "
                 b"entry& e, udp::endpoint const& addr)\n\t{")
    callbacks = (b"m_send_fun(n->first, addr, m_send_buf, ec, {});",
                 b"m_send_fun(s, addr, m_send_buf, ec, {});")
    require(source.count(header) == source.count(signature) == 1 and
            source.count(b"m_send_fun") == 3 and
            all(source.count(site) == 1 and site in source.split(signature)[1] for site in callbacks),
            "unexpected KRPC send sites")
    gate = b"""
        if (!::ito::native::discovery::allowed(m_log, addr)) {
            m_counters.inc_stats_counter(counters::dht_messages_out_dropped);
            return false;
        }"""
    return (source.replace(header, header + b'\n#include "ito_dht_guard.hpp"')
            .replace(signature, signature + gate))


def listeners(source: bytes) -> bytes:
    site = b"interface_to_endpoints(iface, listen_socket_t::accept_incoming, ifs, eps);"
    require(source.count(site) == 1, "unexpected TCP listener setup")
    return source.replace(site, b"""interface_to_endpoints(iface,
                    m_settings.get_bool(settings_pack::enable_incoming_tcp)
                        ? listen_socket_t::accept_incoming : listen_socket_flags_t{}, ifs, eps);""")


def expected(name: str) -> bytes:
    transform = {GUARDED: filtered, SOCKETS: listeners}[name]
    return transform(ORIGINALS[name].read_bytes())


def verify_copy(path: Path) -> None:
    require(not path.is_symlink() and path.read_bytes() == expected(path.name),
            "modified discovery adapter")


if __name__ == "__main__":
    for name in ORIGINALS:
        target = Path(sys.argv[1]) / name
        require(not target.is_symlink(), "unexpected discovery output link")
        body = expected(name)
        if not target.exists() or target.read_bytes() != body:
            temporary = target.with_suffix(".new")
            with temporary.open("xb") as stream:
                stream.write(body)
            temporary.replace(target)
