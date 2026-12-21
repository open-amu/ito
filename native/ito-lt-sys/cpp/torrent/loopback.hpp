// Start with all networking denied. The optional controlled source grants
// exactly one outbound TCP endpoint and a separate, revocable payload gate.
#pragma once

#include "../session/offline.hpp"
#include "../disk/disk.hpp"
#include <libtorrent/extensions/ut_metadata.hpp>
#include <libtorrent/torrent_status.hpp>

namespace ito::native::torrent {

class Loopback {
    enum class Gate { closed, open, surveying };
    Gate gate_ = Gate::closed;
    uint16_t const port_;
    uint64_t completed_ = 0;
    uint64_t current_ = 0;

public:
    explicit Loopback(uint16_t port) : port_(port) {}
    bool enabled() const { return port_ != 0; }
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
            // Keep listen_interfaces empty. No UDP sockets, discovery,
            // inbound TCP, trackers or default extensions are required.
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

    void restrict_ports(lt::session& backend) const
    {
        if (!enabled()) return;
        lt::port_filter ports;
        ports.add_rule(0, UINT16_MAX, lt::port_filter::blocked);
        ports.add_rule(port_, port_, 0);
        backend.set_port_filter(ports);
    }

    void connect(lt::torrent_handle const& handle) const
    {
        if (enabled()) handle.connect_peer({lt::make_address("127.0.0.1"), port_});
    }

    bool observe(lt::torrent_status const& status)
    {
        if (bool(status.flags & lt::torrent_flags::upload_mode) == open()
            || status.total_payload_download < 0) return false;
        auto const sample = static_cast<uint64_t>(status.total_payload_download);
        if (sample < current_ || sample > UINT64_MAX - completed_
            || (!granted() && sample != current_)) return false;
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
        completed_ += current_;
        current_ = 0;
        if (gate_ == Gate::surveying) start(handle);
        else connect(handle);
    }
};
}
