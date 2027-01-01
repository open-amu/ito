"""Pin the shared libtorrent headers and keep retries under roster authority."""

from pathlib import Path
import sys

import dht_transactions
from sources import BRIDGE, ROOT, require

UPSTREAM = ROOT / BRIDGE / "vendor/libtorrent"
ORIGINAL = UPSTREAM / "src/bt_peer_connection.cpp"
GENERATED = "ito_bt_peer_connection.cpp"
PEERS = UPSTREAM / "src/peer_list.cpp"
PEER_LIST = "ito_peer_list.cpp"
OVERLAY = "ito_session_headers"
HEADER = Path("libtorrent/aux_/session_impl.hpp")
SESSION = UPSTREAM / "include" / HEADER
TORRENT_HEADER = Path("libtorrent/torrent.hpp")
TORRENT = UPSTREAM / "include" / TORRENT_HEADER
PEER_HEADER = Path("libtorrent/peer_connection.hpp")
PEER = UPSTREAM / "include" / PEER_HEADER
RPC_HEADER = Path("libtorrent/kademlia/rpc_manager.hpp")
RPC = UPSTREAM / "include" / RPC_HEADER

RETRY = b"""\t\t// there is supposed to be a remote listen port
\t\tint const listen_port = int(root.dict_find_int_value("p"));
\t\tif (listen_port > 0 && peer_info_struct() != nullptr)
\t\t{
\t\t\tt->update_peer_port(listen_port, peer_info_struct(), peer_info::incoming);
\t\t\treceived_listen_port();
\t\t\tif (is_disconnecting()) return;
\t\t}"""


def restricted(source: bytes) -> bytes:
    # Upstream dispatches holepunch before the plugin, then imports the
    # advertised BEP 10 port after it. Neither may create a retry target.
    advertise = b'm["ut_holepunch"] = holepunch_msg;'
    negotiate = b'm_holepunch_id = std::uint8_t(m.dict_find_int_value("ut_holepunch", 0));'
    dispatch = b"on_holepunch();"
    require(source.count(b'"ut_holepunch"') == source.count(b"on_holepunch()") == 2
            and all(source.count(site) == 1 for site in (advertise, negotiate, dispatch)),
            "unexpected built-in holepunch handling")
    require(all(source.count(site) == 1 for site in (
        RETRY, b'root.dict_find_int_value("p")', b"update_peer_port", b"received_listen_port")),
        "unexpected retry endpoint handling")
    return (source.replace(advertise, b"// No holepunch advertisement.")
            .replace(negotiate, b"m_holepunch_id = 0;")
            .replace(dispatch, b"// Never import or forward a routed endpoint.")
            .replace(RETRY, b"\t\t// BEP 10 p never authorizes a retry."))


def port_filter(source: bytes) -> bytes:
    # An inbound connection without a retry endpoint has only a source
    # port. Keep privileged ports and all actual retry candidates filtered.
    function = b"void peer_list::apply_port_filter("
    check = b"if ((filter.access((*i)->port) & port_filter::blocked) == 0)"
    require(source.count(function) == source.count(check) == 1
            and source.index(function) < source.index(check)
            and source.count(b"filter.access((*i)->port)") == 1, "unexpected peer port filter")
    return source.replace(check, b"""auto const* incoming = (*i)->connection;
            if ((filter.access((*i)->port) & port_filter::blocked) == 0
                || ((*i)->port >= 1024 && incoming && !incoming->is_outgoing()
                    && !(*i)->connectable))""")


def session_header(source: bytes) -> bytes:
    # One non-virtual, read-only accessor. No mutable cache, no change in
    # layout. Every translation unit must see this same class definition.
    count = b"int num_connections() const override { return int(m_connections.size()); }"
    require(source.count(count) == source.count(b"connection_map m_connections;") == 1
            and b"ito_connections" not in source, "unexpected session connection map")
    return source.replace(count, count + b"""
            connection_map const& ito_connections() const
            {
                TORRENT_ASSERT(is_single_thread());
                return m_connections;
            }""")


def torrent_header(source: bytes) -> bytes:
    # clear_peers disconnects even active transfers. Declare a single
    # non-virtual operation implemented by the bridge on the network thread.
    clear = b"void clear_peers();"
    require(all(source.count(site) == 1 for site in (
        clear, b"std::unique_ptr<peer_list> m_peer_list;", b"torrent_state get_peer_list_state();",
        b"void peers_erased(std::vector<torrent_peer*> const& peers);",
        b"void update_want_peers();")) and b"ito_forget_peer" not in source,
        "unexpected torrent retry interface")
    return source.replace(clear, clear + b"\n\t\tbool ito_forget_peer(tcp::endpoint const& peer);")


def peer_header(source: bytes) -> bytes:
    # Resume at the next unread message, without another socket operation
    # or another copy. Keep the declaration private and non-virtual.
    account = b"void account_received_bytes(int bytes_transferred);"
    access = [line.strip() for line in source.partition(account)[0].splitlines()
              if line.strip() in {b"public:", b"protected:", b"private:"}]
    require(source.count(account) == 1 and b"ito_receive" not in source
            and access and access[-1] == b"private:", "unexpected peer receive interface")
    return source.replace(account, b"void ito_receive(int bytes, bool prev_choked);\n\t\t" + account)


def verify_copy(output: Path) -> None:
    if output.name == GENERATED:
        expected = restricted(ORIGINAL.read_bytes())
    elif output.name == PEER_LIST:
        expected = port_filter(PEERS.read_bytes())
    else:
        raise ValueError("unexpected peer protocol adapter")
    require(not output.is_symlink() and output.read_bytes() == expected,
            "modified peer protocol adapter")


def verify_overlay(build: Path) -> Path:
    """Require all generated files and no symlinks or extra headers."""
    root = build / OVERLAY
    for path, names in ((root, {"libtorrent"}),
                        (root / "libtorrent", {"aux_", "kademlia", "torrent.hpp", "peer_connection.hpp"}),
                        (root / HEADER.parent, {"session_impl.hpp"}),
                        (root / RPC_HEADER.parent, {"rpc_manager.hpp"})):
        require(not path.is_symlink() and path.is_dir() and {p.name for p in path.iterdir()} == names,
                "unexpected session overlay contents")
    path = root / HEADER
    require(not path.is_symlink() and path.is_file()
            and path.read_bytes() == session_header(SESSION.read_bytes()),
            "modified session connection view")
    path = root / TORRENT_HEADER
    require(not path.is_symlink() and path.is_file()
            and path.read_bytes() == torrent_header(TORRENT.read_bytes()),
            "modified torrent retry interface")
    path = root / PEER_HEADER
    require(not path.is_symlink() and path.is_file()
            and path.read_bytes() == peer_header(PEER.read_bytes()),
            "modified peer receive interface")
    path = root / RPC_HEADER
    require(not path.is_symlink() and path.is_file()
            and path.read_bytes() == dht_transactions.header(RPC.read_bytes()),
            "modified DHT RPC manager layout")
    return root


def write(output: Path, body: bytes) -> None:
    require(not output.is_symlink(), "unexpected peer protocol output link")
    if not output.exists() or output.read_bytes() != body:
        temporary = output.with_suffix(".new")
        with temporary.open("xb") as stream:
            stream.write(body)
        temporary.replace(output)


def generate(build: Path) -> None:
    write(build / GENERATED, restricted(ORIGINAL.read_bytes()))
    write(build / PEER_LIST, port_filter(PEERS.read_bytes()))
    root = build / OVERLAY
    for directory in (root, root / HEADER.parts[0], root / HEADER.parent, root / RPC_HEADER.parent):
        require(not directory.is_symlink(), "unexpected session overlay link")
        directory.mkdir(exist_ok=True)
    write(root / HEADER, session_header(SESSION.read_bytes()))
    write(root / TORRENT_HEADER, torrent_header(TORRENT.read_bytes()))
    write(root / PEER_HEADER, peer_header(PEER.read_bytes()))
    write(root / RPC_HEADER, dht_transactions.header(RPC.read_bytes()))
    verify_overlay(build)


if __name__ == "__main__":
    generate(Path(sys.argv[1]))
