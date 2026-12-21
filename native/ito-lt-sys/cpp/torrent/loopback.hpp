// Both modes have an explicit allowlist of loopback endpoints. Only an
// encrypted swarm grants a listener and an independent upload budget.
#pragma once

#include "loopback/transport.hpp"
#include "../session/offline.hpp"
#include "../disk/disk.hpp"
#include <libtorrent/add_torrent_params.hpp>
#include <libtorrent/extensions/ut_metadata.hpp>
#include <libtorrent/torrent_status.hpp>
#include <stdexcept>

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
        if (enabled()) loopback::configure(params.settings, swarm());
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

    void activate(lt::session& backend) const
    {
        // Even test sessions start closed. Do not install a route until
        // the actual startup policy and the receive budget agree.
        network::verify_closed(backend);
        if (enabled()) loopback::activate(backend, permitted_ports(), swarm());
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
