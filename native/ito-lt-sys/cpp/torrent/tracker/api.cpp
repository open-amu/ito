// Copy numeric endpoints and produce complete snapshots before returning.
// A failed owner still accepts withdrawal and physical inspection.
#include "../entry.hpp"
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

extern "C" uint32_t ito_lt_torrent_configure_transport(uint64_t session, uint32_t connections,
    uint32_t download, uint32_t upload) noexcept
{
    ito_lt_transport const request{connections, download, upload};
    return call(session, Entry::configure_transport, [&](Owner& owner) {
        return owner.configure_transport(request);
    }, Transport::valid(request));
}

extern "C" uint32_t ito_lt_torrent_inspect_transport(uint64_t session, ito_lt_transport* actual) noexcept
{
    if (!ito::native::aligned(actual)) return ITO_LT_INVALID;
    return call(session, Entry::inspect_transport, [&](Owner& owner) {
        return owner.inspect_transport(*actual);
    });
}

extern "C" uint32_t ito_lt_torrent_tracker_route(uint64_t session, uint32_t count,
    uint32_t download, uint32_t upload, uint32_t protocols) noexcept
{
    return call(session, Entry::configure_transport, [&](Owner& owner) {
        return owner.configure_transport({count, download, upload}, protocols);
    });
}

extern "C" uint32_t ito_lt_torrent_proxy_route(uint64_t session, uint32_t count,
    uint32_t download, uint32_t upload, uint32_t protocols, uint32_t port) noexcept
{
    return call(session, Entry::configure_transport, [&](Owner& owner) {
        return owner.configure_transport({count, download, upload}, protocols, uint16_t(port));
    }, port >= 1024 && port <= UINT16_MAX);
}

extern "C" uint32_t ito_lt_torrent_listen_route(uint64_t session, uint32_t count,
    uint32_t download, uint32_t upload, uint32_t protocols, ito_lt_listener listener) noexcept
{
    return call(session, Entry::configure_transport, [&](Owner& owner) {
        return owner.configure_transport({count, download, upload}, protocols | 64u, 0, listener);
    }, listener.port && count && protocols <= 63);
}

extern "C" uint32_t ito_lt_torrent_inspect_route(uint64_t session, ito_lt_route* actual) noexcept
{
    if (!ito::native::aligned(actual)) return ITO_LT_INVALID;
    return call(session, Entry::inspect_route, [&](Owner& owner) {
        return owner.inspect_route(*actual);
    });
}

extern "C" uint32_t ito_lt_torrent_tracker_identity(uint64_t session, ito_lt_identity* actual) noexcept
{
    if (!ito::native::aligned(actual)) return ITO_LT_INVALID;
    return call(session, Entry::tracker_identity, [&](Owner& owner) {
        return owner.tracker_identity(*actual);
    });
}

extern "C" uint32_t ito_lt_tracker_peer_allowed(ito_lt_endpoint peer) noexcept
try {
    return tracker::eligible(peer);
} catch (...) {
    return 0;
}

extern "C" uint32_t ito_lt_torrent_connect_peers(uint64_t session, uint32_t origin,
    ito_lt_endpoint const* peers, uint32_t count) noexcept
try {
    auto const valid = [&] {
        if (!ito::native::aligned(peers) || !tracker::valid_origin(origin)
            || !count || count > tracker::batch_limit) return false;
        for (uint32_t i = 0; i < count; ++i)
            if (!tracker::eligible_from(origin, peers[i])) return false;
        return true;
    };
    return call(session, Entry::connect_peers, [&](Owner& owner) {
        return owner.connect_peers(origin, peers, count);
    }, valid());
} catch (...) {
    return ITO_LT_FAILED;
}

extern "C" uint32_t ito_lt_torrent_discard_candidates(uint64_t session, uint32_t origin) noexcept
{
    return call(session, Entry::discard_candidates, [&](Owner& owner) {
        return owner.discard_candidates(origin);
    }, tracker::valid_origin(origin));
}
