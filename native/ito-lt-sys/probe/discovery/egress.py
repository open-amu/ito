"""Adapt the pinned DHT sender in the probe build directory only."""
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
SOURCE = HERE.parents[1] / "vendor/libtorrent/src/kademlia/dht_tracker.cpp"
GENERATED = "ito_dht_tracker.cpp"
CONTROL = "ito_dht_control.cpp"
LISTENER = SOURCE.parents[1] / "session_impl.cpp"
UDP_ONLY = "ito_session_impl.cpp"


def filtered(original: bytes, control: bool) -> bytes:
    signature = (b"bool dht_tracker::send_packet(aux::listen_socket_handle const& s, "
                 b"entry& e, udp::endpoint const& addr)\n\t{")
    paths = [b"m_send_fun(n->first, addr, m_send_buf, ec, {});",
             b"m_send_fun(s, addr, m_send_buf, ec, {});"]
    if (original.count(signature) != 1 or original.count(b"m_send_fun(") != 3
            or any(original.count(path) != 1 or path not in original.split(signature)[1]
                   for path in paths)):
        raise ValueError("unexpected DHT send sites")
    gate = b"" if control else b"""
        if (!::ito::discovery::allow(m_log, addr)) {
            m_counters.inc_stats_counter(counters::dht_messages_out_dropped);
            return false;
        }"""
    gate += b"""
        // Independent fixture containment. Reaching this guard never
        // earns the policy-drop evidence required by the experiment.
        if (!addr.address().is_loopback()) return false;"""
    return b'#include "egress.hpp"\n' + original.replace(signature, signature + gate)


def udp_only(original: bytes) -> bytes:
    site = b"interface_to_endpoints(iface, listen_socket_t::accept_incoming, ifs, eps);"
    if original.count(site) != 1:
        raise ValueError("unexpected listener construction")
    return original.replace(site, b"""interface_to_endpoints(iface,
                    m_settings.get_bool(settings_pack::enable_incoming_tcp)
                        ? listen_socket_t::accept_incoming : listen_socket_flags_t{}, ifs, eps);""")


def emit(target: Path, body: bytes) -> None:
    if target.is_symlink():
        raise ValueError("unexpected DHT output link")
    if not target.exists() or target.read_bytes() != body:
        temporary = target.with_suffix(".new")
        with temporary.open("xb") as stream:
            stream.write(body)
        temporary.replace(target)


def inputs() -> dict[str, bytes]:
    return {GENERATED: filtered(SOURCE.read_bytes(), False),
            CONTROL: filtered(SOURCE.read_bytes(), True),
            UDP_ONLY: udp_only(LISTENER.read_bytes())}


def verify(build: Path) -> None:
    for name, body in inputs().items():
        output = build / name
        if output.is_symlink() or output.read_bytes() != body:
            raise ValueError("modified discovery adapter")


if __name__ == "__main__":
    for filename, content in inputs().items():
        emit(Path(sys.argv[1]) / filename, content)
