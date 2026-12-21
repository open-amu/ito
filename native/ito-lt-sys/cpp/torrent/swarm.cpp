// Only a confirmed selection on the controlled loopback network can
// authorize sharing. No grant survives a pause, loss or failed read.
#include "owner.hpp"
#include <libtorrent/peer_info.hpp>

namespace ito::native::torrent {
void Owner::revoke(bool reconnect)
{
    if (!disk_.upload().revoke() || !source_.loaded()) return;
    // Cancel queued sends and fence the network thread. A detached
    // buffer still consumes its permit until libtorrent returns it.
    auto handle = source_.handle();
    handle.clear_peers();
    handle.status({});
    if (reconnect && motion_.running()) network_.connect(handle);
}

uint32_t Owner::set_upload(bool enabled)
{
    if (!network_.swarm() || !source_.loaded()) return ITO_LT_INVALID;
    if (!enabled) {
        revoke(true);
        return ITO_LT_OK;
    }
    if (!network_.open() || !ready() || !motion_.running() || !selection_.confirmed()
        || observations_.diagnostics_pending() || observations_.health().needs_recheck())
        return ITO_LT_BUSY;
    auto& gate = disk_.upload();
    if (gate.status().enabled) return ITO_LT_OK;
    auto metadata = source_.share_metadata();
    if (!metadata) return ITO_LT_BUSY;
    return gate.enable({metadata, selection_.shareable(metadata->files())})
        ? ITO_LT_OK : ITO_LT_BUSY;
}

uint32_t Owner::swarm(ito_lt_swarm& observation)
{
    if (!network_.swarm() || !source_.loaded()) return ITO_LT_INVALID;
    // A host may poll this counter before the next picker inspection.
    // Fence queued sends as soon as the disk has invalidated its grant.
    if (disk_.upload().status().suspect >= 0) revoke(true);
    auto const& handle = source_.handle();
    auto const status = handle.status(lt::torrent_handle::query_pieces);
    if (!network_.observe(status)) return ITO_LT_FAILED;
    std::vector<lt::peer_info> peers;
    handle.get_peer_info(peers);
    uint32_t encrypted = 0;
    uint32_t incoming = 0;
    for (auto const& peer : peers) {
        if (!(peer.flags & lt::peer_info::rc4_encrypted)) continue;
        ++encrypted;
        if (!(peer.flags & lt::peer_info::local_connection)) ++incoming;
    }
    int const down = handle.download_limit();
    int const up = handle.upload_limit();
    if (down <= 0 || up <= 0) return ITO_LT_FAILED;
    auto const grant = disk_.upload().status();
    bool eligible = false;
    if (grant.permission) {
        for (auto const piece : status.pieces.range()) {
            if (!status.pieces[piece] || !grant.permission->covers(piece)
                || observations_.health().suspect(piece)) continue;
            eligible = true;
            break;
        }
    }
    observation = {network_.uploaded(), grant.rejected, backend_.listen_port(), encrypted,
                   incoming, grant.enabled, eligible, grant.pending, grant.suspect >= 0,
                   static_cast<uint32_t>(down), static_cast<uint32_t>(up)};
    return ITO_LT_OK;
}
}
