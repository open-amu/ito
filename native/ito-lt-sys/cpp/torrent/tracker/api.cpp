// Copy numeric endpoints and produce complete snapshots before returning.
// A failed owner still accepts withdrawal and physical inspection.
#include "../registry.hpp"
#include "../../session/outputs.hpp"

using namespace ito::native::torrent;

extern "C" uint32_t ito_lt_torrent_open_trackers(uint32_t limit, uint64_t* session) noexcept
try {
    if (!ito::native::aligned(session) || !limit || limit > ITO_LT_MAX_QUEUE) return ITO_LT_INVALID;
    if (!ito_lt_library_version()) return ITO_LT_FAILED;
    return torrents().open(limit, *session, PeerTransport::tracked());
} catch (...) {
    return ITO_LT_FAILED;
}

extern "C" uint32_t ito_lt_torrent_tracker_route(uint64_t session, uint32_t count,
    uint32_t download, uint32_t upload, uint32_t protocols) noexcept
try {
    return torrents().call(session, [&](Owner& owner) {
        return owner.configure_transport({count, download, upload}, protocols);
    });
} catch (...) {
    return ITO_LT_FAILED;
}

extern "C" uint32_t ito_lt_torrent_proxy_route(uint64_t session, uint32_t count,
    uint32_t download, uint32_t upload, uint32_t protocols, uint32_t port) noexcept
try {
    if (port < 1024 || port > UINT16_MAX) return ITO_LT_INVALID;
    return torrents().call(session, [&](Owner& owner) {
        return owner.configure_transport({count, download, upload}, protocols, uint16_t(port));
    });
} catch (...) {
    return ITO_LT_FAILED;
}

extern "C" uint32_t ito_lt_torrent_listen_route(uint64_t session, uint32_t count,
    uint32_t download, uint32_t upload, uint32_t protocols, ito_lt_listener listener) noexcept
try {
    if (!listener.port || !count || protocols > 63) return ITO_LT_INVALID;
    return torrents().call(session, [&](Owner& owner) {
        return owner.configure_transport({count, download, upload}, protocols | 64u, 0, listener);
    });
} catch (...) {
    return ITO_LT_FAILED;
}

extern "C" uint32_t ito_lt_torrent_inspect_route(uint64_t session, ito_lt_route* actual) noexcept
try {
    if (!ito::native::aligned(actual)) return ITO_LT_INVALID;
    return torrents().call(session, [&](Owner& owner) { return owner.inspect_route(*actual); });
} catch (...) {
    return ITO_LT_FAILED;
}

extern "C" uint32_t ito_lt_torrent_tracker_identity(uint64_t session, ito_lt_identity* actual) noexcept
try {
    if (!ito::native::aligned(actual)) return ITO_LT_INVALID;
    return torrents().call(session, [&](Owner& owner) {
        return owner.call([&](Owner& live) { return live.tracker_identity(*actual); });
    });
} catch (...) {
    return ITO_LT_FAILED;
}

extern "C" uint32_t ito_lt_tracker_peer_allowed(uint32_t address, uint32_t port) noexcept
{
    return tracker::eligible({address, port});
}

extern "C" uint32_t ito_lt_torrent_connect_peers(uint64_t session, uint32_t origin,
    ito_lt_endpoint const* peers, uint32_t count) noexcept
try {
    if (!ito::native::aligned(peers) || !origin || origin > 32 || (origin & (origin - 1))
        || !count || count > tracker::maximum) return ITO_LT_INVALID;
    for (uint32_t i = 0; i < count; ++i)
        if (origin == 32 ? (!tracker::private_ip(peers[i].address) || peers[i].port < 1024
                             || peers[i].port > UINT16_MAX) : !tracker::eligible(peers[i]))
            return ITO_LT_INVALID;
    return torrents().call(session, [&](Owner& owner) {
        return owner.call([&](Owner& live) { return live.connect_peers(origin, peers, count); });
    });
} catch (...) {
    return ITO_LT_FAILED;
}
