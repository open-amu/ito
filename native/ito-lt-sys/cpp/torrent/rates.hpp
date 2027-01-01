// Only the managed transport uses a distinguished ABI value for an
// unlimited rate. Libtorrent represents that throttle as zero.
#pragma once

#include "ito_lt.h"
#include <libtorrent/session.hpp>
#include <stdexcept>

namespace ito::native::torrent::rates {
// An unlimited rate sorts after every finite rate, so changing back
// to a finite ceiling always discards the old allowance.
static_assert(ITO_LT_UNLIMITED_RATE > ITO_LT_SESSION_RATE);

constexpr int throttle(uint32_t rate)
{
    if (rate == ITO_LT_UNLIMITED_RATE) return 0;
    if (!rate || rate > ITO_LT_SESSION_RATE) throw std::runtime_error("invalid active rate");
    return static_cast<int>(rate);
}

inline ito_lt_transport channels(lt::session& backend, lt::settings_pack const& actual)
{
    using sp = lt::settings_pack;
    auto const channel = backend.get_peer_class(lt::session::global_peer_class_id);
    int const count = actual.get_int(sp::connections_limit);
    if (count < 1 || count > ITO_LT_SESSION_CONNECTIONS || channel.connection_limit_factor != 100
        || channel.upload_limit != actual.get_int(sp::upload_rate_limit)
        || channel.download_limit != actual.get_int(sp::download_rate_limit))
        throw std::runtime_error("unverified transport limits");
    auto const rate = [](int value) -> uint32_t {
        if (value < 0 || value > ITO_LT_SESSION_RATE) throw std::runtime_error("invalid throttle");
        return value ? static_cast<uint32_t>(value) : ITO_LT_UNLIMITED_RATE;
    };
    return {static_cast<uint32_t>(count), rate(channel.download_limit), rate(channel.upload_limit)};
}
}
