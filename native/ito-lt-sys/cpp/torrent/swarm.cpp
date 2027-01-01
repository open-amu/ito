// Only a confirmed selection on an approved peer transport can
// authorize sharing. No grant survives a pause, loss or failed read.
#include "owner.hpp"
#include "../session/endpoint.hpp"
#include <libtorrent/peer_info.hpp>
#include <libtorrent/torrent.hpp>
#include <cstring>
#include <future>

namespace ito::native::torrent {
namespace {
struct Connections {
    uint32_t encrypted = 0;
    uint32_t plaintext = 0;
    uint32_t incoming = 0;
    uint32_t pex = 0;

    void record(lt::peer_connection& peer, lt::peer_info const& info)
    {
        using flags = lt::peer_info;
        if (info.flags & (flags::rc4_encrypted | flags::plaintext_encrypted)) ++encrypted;
        else ++plaintext;
        if (!(info.flags & flags::local_connection)) ++incoming;
        else if (tracker::Handshake::supplies_pex(peer)) ++pex;
    }
};

struct ConnectedPeers {
    ito_lt_connected_peers page{};

    void record(lt::peer_connection const& peer, lt::peer_info const& info)
    {
        if (page.count == ITO_LT_MAX_CONNECTED_PEERS || peer.is_disconnecting()) return;
        auto& row = page.rows[page.count++];
        row.address = network::encode(info.ip.address(), info.ip.port());
        row.progress_ppm = static_cast<uint32_t>(info.progress_ppm);
        row.download_bytes_per_second = static_cast<uint32_t>(info.payload_down_speed);
        row.upload_bytes_per_second = static_cast<uint32_t>(info.payload_up_speed);
        // Never truncate a remote string into a different client name.
        if (!info.client.empty() && info.client.size() <= sizeof(row.client)) {
            row.client_size = static_cast<uint32_t>(info.client.size());
            std::memcpy(row.client, info.client.data(), info.client.size());
        }
    }
};

// Sample the handshake and its grant in the same session turn. Matching
// an endpoint after get_peer_info returns could pair two different peers.
template<class Sample>
Sample connections(lt::session& backend, lt::torrent_handle const& handle)
{
    std::packaged_task<Sample()> sample([handle] {
        auto const torrent = handle.native_handle();
        if (!torrent) throw lt::system_error(lt::errors::invalid_torrent_handle);
        Sample result;
        for (auto* peer : *torrent) {
            if (peer->associated_torrent().expired()) continue;
            lt::peer_info info;
            peer->get_peer_info(info);
            using flags = lt::peer_info;
            if (info.flags & (flags::connecting | flags::handshake)) continue;
            result.record(*peer, info);
        }
        return result;
    });
    auto result = sample.get_future();
    lt::post(backend.get_context(), [task = std::move(sample)]() mutable { task(); });
    return result.get();
}
}

uint32_t Owner::connected_peers(ito_lt_connected_peers& page)
{
    if (!source_.loaded() || !(network_.loopback() || network_.tracked_transfer()))
        return ITO_LT_INVALID;
    if (!ready() || !network_.open() || !motion_.running() || !selection_.confirmed()
        || observations_.health().needs_recheck() || disk_.upload().status().suspect >= 0
        || (network_.tracked_transfer() && !transport_.protocols())) return ITO_LT_BUSY;
    auto const current = connections<ConnectedPeers>(*backend_, source_.handle());
    if (network_.tracked_transfer()) {
        // A stale roster or a changed native budget makes this sample
        // unusable. Leave reconciliation to the ordinary network review.
        ito_lt_route actual{};
        if (inspect_route(actual) != ITO_LT_OK
            || current.page.count > actual.transport.connections) return ITO_LT_BUSY;
    }
    page = current.page;
    return ITO_LT_OK;
}

void Owner::revoke()
{
    if (!disk_.upload().revoke() || !source_.loaded()) return;
    // Cancel queued sends and fence the network thread. A detached
    // buffer still consumes its permit until libtorrent returns it.
    auto handle = source_.handle();
    // In 2.0.16 the picker can retain peer pointers across disconnects.
    // Keep the roster intact. Only the session thread may touch the
    // native torrent. Deliver any exception to the owner through the fence.
    std::packaged_task<void()> disconnect([handle] {
        auto const torrent = handle.native_handle();
        if (!torrent) throw lt::system_error(lt::errors::invalid_torrent_handle);
        torrent->disconnect_all(lt::error_code{}, lt::operation_t::unknown);
    });
    auto done = disconnect.get_future();
    lt::post(backend_->get_context(), [task = std::move(disconnect)]() mutable { task(); });
    done.get();
    if (motion_.running()) network_.connect(handle);
}

uint32_t Owner::set_upload(bool enabled)
{
    if (!network_.supports_upload() || !source_.loaded()) return ITO_LT_INVALID;
    if (!enabled) {
        revoke();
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
    if (!network_.supports_upload() || !source_.loaded()) return ITO_LT_INVALID;
    // A host may poll this counter before the next picker inspection.
    // Fence queued sends as soon as the disk has invalidated its grant.
    if (disk_.upload().status().suspect >= 0) revoke();
    auto const& handle = source_.handle();
    auto status = handle.status(lt::torrent_handle::query_pieces);
    if (!network_.observe(status)) return ITO_LT_FAILED;
    auto const [encrypted, plaintext, incoming, pex] = connections<Connections>(*backend_, handle);
    // Count only completed handshakes. A plain transport has neither RC4
    // payloads nor the obfuscated handshake of plaintext_encrypted.
    if (network_.swarm() && (network_.plaintext() ? encrypted : plaintext)) return ITO_LT_FAILED;
    ito_lt_transport limits{};
    if (network_.tracked_transfer()) {
        limits = transport_.physical(*backend_);
    } else {
        limits.download = static_cast<uint32_t>(handle.download_limit());
        limits.upload = static_cast<uint32_t>(handle.upload_limit());
        if (!Transport::valid_rate(limits.download) || !Transport::valid_rate(limits.upload))
            return ITO_LT_FAILED;
    }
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
    uint64_t accepted = 0;
    if (source_.known() && status.pieces.size() == source_.metadata().num_pieces()) {
        auto const& metadata = source_.metadata();
        observations_.health().filter(status.pieces);
        auto const last = metadata.last_piece();
        accepted = static_cast<uint64_t>(status.pieces.count()) * metadata.piece_length();
        if (status.pieces[last]) accepted -= metadata.piece_length() - metadata.piece_size(last);
    }
    observation = {network_.uploaded(), grant.rejected, backend_->listen_port(), encrypted,
                   incoming, grant.enabled, eligible, grant.pending, grant.suspect >= 0,
                   limits.download, limits.upload, plaintext, accepted, pex};
    return ITO_LT_OK;
}
}
