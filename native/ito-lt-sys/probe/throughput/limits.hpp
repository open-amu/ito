// Check the route-specific torrent caps separately from the session limits.
// Synthetic source requests must not inherit a candidate's upload policy.
#pragma once

#include "sample.hpp"
#include <libtorrent/disk_interface.hpp>
#include <libtorrent/session.hpp>
#include <libtorrent/torrent_handle.hpp>
#include <stdexcept>
#include <string_view>

namespace throughput {
constexpr int connections = 16;
constexpr int receive_buffer = 512 * 1024;

// Keep the synthetic source and receiver fixed between revisions.
// Mirror the candidate independently of the managed settings helper.
inline int initial_window(bool candidate) { return candidate ? 32768 : 16384; }

struct Limits {
    int upload;
    int download;
};

inline Limits source_limits(std::string_view quota)
{
    if (quota == "uncapped") return {0, 0};
    if (quota == "upload-only") return {rate, 0};
    if (quota == "bidirectional") return {rate, rate};
    throw std::invalid_argument("unknown source quota");
}

inline int limit(int value)
{
    // A torrent without a peer class reports -1. An unlimited direction
    // within an existing class reports 0.
    if (value < -1) throw std::runtime_error("invalid quota readback");
    return value == -1 ? 0 : value;
}

inline Limits verify(lt::session& session, lt::torrent_handle const& handle, Limits expected,
                     bool candidate = false)
{
    using sp = lt::settings_pack;
    auto const cfg = session.get_settings();
    if (cfg.get_int(sp::disk_io_write_mode) != sp::enable_os_cache)
        throw std::runtime_error("inconsistent peer write mode");
    Limits const actual{limit(handle.upload_limit()), limit(handle.download_limit())};
    if (cfg.get_int(sp::connections_limit) != connections
        || cfg.get_int(sp::connections_slack) != 0
        || cfg.get_int(sp::max_peer_recv_buffer_size) != receive_buffer
        || cfg.get_int(sp::max_allowed_in_request_queue) != 32
        || cfg.get_int(sp::send_buffer_watermark) != 32768
        || cfg.get_int(sp::send_buffer_low_watermark) != (candidate ? 2 : 1) * lt::default_block_size
        || cfg.get_int(sp::upload_rate_limit) != 0 || cfg.get_int(sp::download_rate_limit) != 0
        || actual.upload != expected.upload || actual.download != expected.download)
        throw std::runtime_error("inconsistent peer limits");
    return actual;
}
}
