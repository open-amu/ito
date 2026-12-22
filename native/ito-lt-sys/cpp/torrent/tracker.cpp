// The tracker client lives outside libtorrent. Only the wire identity,
// counters and explicitly approved numeric endpoints cross this boundary.
#include "owner.hpp"
#include <libtorrent/random.hpp>
#include <libtorrent/string_util.hpp>
#include <algorithm>

namespace ito::native::torrent {
void Transport::register_identity(lt::session& backend)
{
    // The pinned library fills only the suffix of short fingerprints on
    // each connect. A complete peer ID keeps every handshake on this identity.
    fingerprint_ = "-IT0100-";
    fingerprint_.resize(20);
    lt::url_random({&fingerprint_[8], 12});
    key_ = lt::random(UINT32_MAX);
    lt::settings_pack settings;
    settings.set_str(lt::settings_pack::peer_fingerprint, fingerprint_);
    settings.set_bool(lt::settings_pack::allow_multiple_connections_per_ip, true);
    settings.set_bool(lt::settings_pack::close_redundant_connections, false);
    settings.set_int(lt::settings_pack::max_allowed_in_request_queue, ITO_LT_UPLOAD_JOBS);
    settings.set_int(lt::settings_pack::send_buffer_watermark, 2 * ITO_LT_BLOCK);
    settings.set_int(lt::settings_pack::send_buffer_low_watermark, ITO_LT_BLOCK);
    backend.apply_settings(settings);
}

bool Transport::identify(lt::session& backend, ito_lt_identity& actual) const
{
    auto const settings = backend.get_settings();
    auto const& id = settings.get_str(lt::settings_pack::peer_fingerprint);
    if (id != fingerprint_ || id.size() != sizeof(actual.peer_id)
        || settings.get_bool(lt::settings_pack::anonymous_mode)
        || settings.get_bool(lt::settings_pack::close_redundant_connections)
        || settings.get_int(lt::settings_pack::max_allowed_in_request_queue) != ITO_LT_UPLOAD_JOBS
        || settings.get_int(lt::settings_pack::send_buffer_watermark) != 2 * ITO_LT_BLOCK
        || settings.get_int(lt::settings_pack::send_buffer_low_watermark) != ITO_LT_BLOCK
        || !settings.get_bool(lt::settings_pack::allow_multiple_connections_per_ip)) return false;
    std::copy(id.begin(), id.end(), actual.peer_id);
    actual.key = key_;
    return true;
}

uint32_t Owner::inspect_route(ito_lt_route& actual)
try {
    if (!network_.tracked_transfer()) return ITO_LT_INVALID;
    if (!backend_) {
        actual = {};
        return ITO_LT_OK;
    }
    if (!source_.loaded()) return ITO_LT_INVALID;
    if (transport_.pex()->enabled() != bool(transport_.protocols() & 16)) return ITO_LT_FAILED;
    if (transport_.protocols()) {
        ito_lt_identity identity{};
        if (!transport_.identify(*backend_, identity)) return ITO_LT_FAILED;
    }
    return transport_.observe(*backend_, source_.handle(), actual) ? ITO_LT_OK : ITO_LT_FAILED;
} catch (...) {
    return ITO_LT_FAILED;
}

uint32_t Owner::tracker_identity(ito_lt_identity& actual)
{
    if (!network_.tracked_transfer() || !source_.known() || !transport_.protocols())
        return ITO_LT_INVALID;
    if (!ready() || !motion_.running() || !selection_.confirmed() || ingest_.pending()
        || observations_.diagnostics_pending() || observations_.health().needs_recheck())
        return ITO_LT_BUSY;
    ito_lt_route observed{};
    if (inspect_route(observed) != ITO_LT_OK) return ITO_LT_FAILED;
    auto const& handle = source_.handle();
    auto const status = handle.status({});
    auto const& metadata = source_.metadata();
    ito_lt_identity result{};
    if (!network_.observe(status) || !transport_.identify(*backend_, result)
        || status.total_done < 0 || status.total_done > status.total || status.total > metadata.total_size())
        return ITO_LT_FAILED;
    auto const& hash = metadata.info_hashes().v1;
    std::copy(hash.begin(), hash.end(), result.info_hash);
    result.downloaded = network_.payload();
    result.uploaded = network_.uploaded();
    // Both counters exclude padding. Unlike total_wanted, total includes
    // unselected payload. No partial block counts as a verified piece.
    result.left = uint64_t(status.total - status.total_done);
    actual = result;
    return ITO_LT_OK;
}

uint32_t Owner::connect_peers(uint32_t origin, ito_lt_endpoint const* peers, uint32_t count)
{
    if (!(transport_.protocols() & origin) || !network_.open()) return ITO_LT_INVALID;
    ito_lt_identity identity{};
    auto const allowed = tracker_identity(identity);
    if (allowed != ITO_LT_OK) return allowed;
    auto& roster = transport_.roster();
    auto next = roster;
    auto const merged = next.append(origin, peers, count);
    if (merged != ITO_LT_OK) return merged;
    next.install(*backend_);
    roster = std::move(next);
    ito_lt_route observed{};
    if (inspect_route(observed) != ITO_LT_OK) return ITO_LT_FAILED;
    transport_.pex()->allow(peers, count);
    roster.connect(source_.handle());
    return ITO_LT_OK;
}
}
