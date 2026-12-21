// Both modes have an explicit allowlist of loopback endpoints. Only an
// encrypted swarm grants a listener and an independent upload budget.
#pragma once

#include "receive.hpp"
#include "../session/offline.hpp"
#include <stdexcept>
#include "../disk/disk.hpp"
#include <libtorrent/add_torrent_params.hpp>
#include <libtorrent/extensions/ut_metadata.hpp>
#include <libtorrent/torrent_status.hpp>

namespace ito::native::torrent {

class Loopback {
    enum class Gate { closed, open, surveying };
    Gate gate_ = Gate::closed;
    std::vector<uint16_t> seeds_;
    int download_limit_ = 0;
    int upload_limit_ = 0;
    uint64_t sent_ = 0;
    uint64_t uploading_ = 0;
    uint64_t completed_ = 0;
    uint64_t current_ = 0;

public:
    explicit Loopback(uint16_t port) { if (port) seeds_.push_back(port); }
    Loopback(std::vector<uint16_t> seeds, int down, int up)
        : seeds_(std::move(seeds)), download_limit_(down), upload_limit_(up) {}
    bool enabled() const { return !seeds_.empty(); }
    bool swarm() const { return upload_limit_ != 0; }
    uint64_t uploaded() const { return sent_ + uploading_; }

    void configure(lt::add_torrent_params& params) const
    {
        if (!swarm()) return;
        // The tagged disk path, not an unconditional extension, owns
        // upload admission. No default plugins, trackers or web seeds.
        params.extensions.clear();
        params.download_limit = download_limit_;
        params.upload_limit = upload_limit_;
    }
    bool granted() const { return gate_ != Gate::closed; }
    bool open() const { return gate_ == Gate::open; }
    uint64_t payload() const { return completed_ + current_; }

    lt::session_params settings(ManagedDisk& disk, uint32_t limit) const
    {
        using sp = lt::settings_pack;
        namespace cat = lt::alert_category;
        auto params = offline_settings(limit);
        params.settings.set_int(sp::allowed_fast_set_size, 0);
        params.settings.set_int(sp::alert_mask, cat::error | cat::storage | cat::status);
        if (enabled()) {
            ReceiveLimits::apply(params.settings);
            // Metadata peers are never allowed to expand the allowlist.
            auto const policy = swarm() ? sp::pe_forced : sp::pe_disabled;
            params.settings.set_int(sp::in_enc_policy, policy);
            params.settings.set_int(sp::out_enc_policy, policy);
            if (swarm()) {
                params.settings.set_int(sp::allowed_enc_level, sp::pe_rc4);
                params.settings.set_str(sp::listen_interfaces, "127.0.0.1:0");
                params.settings.set_bool(sp::enable_incoming_tcp, true);
                params.settings.set_bool(sp::allow_multiple_connections_per_ip, true);
                params.settings.set_int(sp::max_allowed_in_request_queue, ITO_LT_UPLOAD_JOBS);
                params.settings.set_int(sp::send_buffer_watermark, 2 * ITO_LT_BLOCK);
                params.settings.set_int(sp::send_buffer_low_watermark, ITO_LT_BLOCK);
            }
            auto const local = lt::make_address("127.0.0.1");
            params.ip_filter.add_rule(local, local, 0);
            params.settings.set_str(sp::outgoing_interfaces, "127.0.0.1");
            params.settings.set_bool(sp::enable_outgoing_tcp, true);
            // The metadata peer still owes v2 piece proofs while the
            // payload gate is closed. Do not discard it as upload-only.
            params.settings.set_bool(sp::close_redundant_connections, false);
            params.settings.set_int(sp::max_metadata_size, ITO_LT_MAX_META);
            params.settings.set_int(sp::max_piece_count, ITO_LT_MAX_PIECES);
            params.settings.set_int(sp::min_reconnect_time, 1);
        }
        disk.configure(params);
        return params;
    }

    lt::port_filter permitted_ports() const
    {
        lt::port_filter ports;
        ports.add_rule(0, UINT16_MAX, lt::port_filter::blocked);
        for (auto port : seeds_) ports.add_rule(port, port, 0);
        return ports;
    }

    void restrict_ports(lt::session& backend) const
    {
        if (!enabled()) return;
        // Apply the ordinary connection factor even on loopback.
        lt::ip_filter classes;
        auto const local = lt::make_address("127.0.0.1");
        auto const global = lt::session::global_peer_class_id;
        auto const mask = 1u << static_cast<uint32_t>(global);
        classes.add_rule(local, local, mask);
        backend.set_peer_class_filter(classes);
        backend.set_port_filter(permitted_ports());
        if (!ReceiveLimits::matches(backend.get_settings())
            || backend.get_peer_class_filter().access(local) != mask
            || backend.get_peer_class(global).connection_limit_factor != 100)
            throw std::runtime_error("unverified peer receive limits");
    }

    void connect(lt::torrent_handle const& handle) const
    {
        auto const flags = swarm() && handle.info_hashes().has_v2()
            ? lt::pex_encryption | lt::pex_lt_v2 : lt::pex_encryption;
        for (auto port : seeds_) handle.connect_peer({lt::make_address("127.0.0.1"), port}, {}, flags);
    }

    bool observe(lt::torrent_status const& status)
    {
        if (bool(status.flags & lt::torrent_flags::upload_mode) == open()
            || status.total_payload_download < 0) return false;
        auto const sample = static_cast<uint64_t>(status.total_payload_download);
        if (sample < current_ || sample > UINT64_MAX - completed_
            || (!granted() && sample != current_)) return false;
        if (status.total_payload_upload < 0) return false;
        auto const uploaded = static_cast<uint64_t>(status.total_payload_upload);
        if (uploaded < uploading_ || uploaded > UINT64_MAX - sent_ || (!swarm() && uploaded))
            return false;
        uploading_ = uploaded;
        current_ = sample;
        return true;
    }

    void start(lt::torrent_handle const& handle)
    {
        if (open()) return;
        gate_ = Gate::open;
        handle.unset_flags(lt::torrent_flags::upload_mode);
        connect(handle);
    }

    void interrupt(lt::torrent_handle const& handle)
    {
        if (!open()) return;
        gate_ = Gate::surveying;
        handle.set_flags(lt::torrent_flags::upload_mode);
    }

    void verified(lt::torrent_handle const& handle, bool running)
    {
        if (gate_ == Gate::surveying && running) start(handle);
    }

    void reset(lt::torrent_handle const& handle)
    {
        interrupt(handle);
        gate_ = Gate::closed;
    }

    // libtorrent restarts the per-announce payload counter on resume.
    // A completed pause already fenced the final sample of this interval.
    void resume(lt::torrent_handle const& handle)
    {
        sent_ += uploading_;
        uploading_ = 0;
        completed_ += current_;
        current_ = 0;
        if (gate_ == Gate::surveying) start(handle);
        else connect(handle);
    }
};
}
