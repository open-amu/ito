// The first successful admission fixes the only handle and its source.
// Acquired metadata must still match the requested topics and file policy
// before any layout or peer payload can be exposed.
#pragma once

#include "peer_transport.hpp"
#include "policy.hpp"
#include "preload.hpp"
#include "startup.hpp"
#include "tracker/handshake.hpp"

namespace ito::native::torrent {

// The initial peer handshake chooses v1 for hybrids. For pure v2 only
// the wire topic is truncated, never the identity used to verify content.
inline lt::sha1_hash wire_topic(lt::info_hash_t const& hashes)
{
    return hashes.has_v1() ? hashes.v1 : hashes.get(lt::protocol_version::V2);
}

class Source {
    Members members_;
    lt::torrent_handle handle_;
    lt::info_hash_t requested_;
    std::shared_ptr<lt::torrent_info const> metadata_;

public:
    lt::torrent_handle const& handle() const { return handle_; }
    Members const& members() const { return members_; }
    bool loaded() const { return handle_.is_valid(); }
    bool known() const { return bool(metadata_); }
    lt::torrent_info const& metadata() const { return *metadata_; }
    std::shared_ptr<lt::torrent_info const> share_metadata() const { return metadata_; }
    bool contains(uint32_t index) const
    {
        return known() && index < static_cast<uint32_t>(metadata_->num_pieces());
    }

    uint32_t add(lt::session& backend, PeerTransport const& network, ManagedDisk const& disk,
                 bool magnet,
                 uint8_t const* data, uint32_t length, std::shared_ptr<tracker::Pex> pex = {})
    {
        if (loaded() || network.loopback() != magnet) return ITO_LT_INVALID;
        std::shared_ptr<lt::torrent_info> local;
        if (magnet) {
            requested_ = topics(data, length);
            if (!requested_.has_v1() && !requested_.has_v2()) return ITO_LT_INVALID;
        } else {
            local = parse(data, length, &members_);
            if (!local || (network.tracked_transfer()
                && wire_topic(local->info_hashes()).is_all_zeros())) return ITO_LT_INVALID;
            metadata_ = local;
        }
        auto params = admission(std::move(local));
        network.configure(params);
        if (network.tracked_transfer()) {
            if (!metadata_ || members_.site()) pex.reset();
            params.extensions.emplace_back([pex](lt::torrent_handle const&, lt::client_data_t) {
                return std::make_shared<tracker::Handshake>(pex);
            });
        }
        if (network.supports_upload()) {
            params.extensions.emplace_back([gate = disk.upload_gate()](lt::torrent_handle const&,
                                                                        lt::client_data_t) {
                return std::make_shared<Preload>(gate);
            });
        }
        if (magnet || network.tracked_transfer()) {
            params.extensions.emplace_back([budget = disk.budget()](lt::torrent_handle const&,
                                                                    lt::client_data_t) {
                return std::make_shared<ReceiveGate>(budget);
            });
        }
        if (magnet) {
            params.info_hashes = requested_;
            params.extensions.push_back(lt::create_ut_metadata_plugin);
        }
        lt::error_code error;
        handle_ = backend.add_torrent(params, error);
        if (error || !loaded()) return ITO_LT_FAILED;
        if (network.swarm())
            StartupQuota::swarm(backend, handle_, params.download_limit, params.upload_limit);
        network.connect(handle_);
        return ITO_LT_OK;
    }

    bool observe(bool has_metadata)
    {
        if (!has_metadata) return !known();
        if (known()) return true;
        auto metadata = handle_.torrent_file();
        if (!metadata || !matches(*metadata, requested_, members_)) return false;
        metadata_ = std::move(metadata);
        return true;
    }

    void describe(ito_lt_file* files, std::vector<lt::download_priority_t> const& actual) const
    {
        auto const& layout = metadata_->files();
        pages(actual.size(), [&](size_t first, size_t end) {
            for (auto index = first; index < end; ++index) {
                lt::file_index_t const slot{static_cast<int>(index)};
                files[index] = {static_cast<uint64_t>(layout.file_size(slot)), members_.hidden(slot),
                                actual[index] != lt::dont_download};
            }
            return true;
        });
    }
};
}
