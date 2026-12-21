// Each pull consumes the upstream borrow synchronously. A lost batch can
// revoke evidence immediately but cannot serve as its own replacement.
#pragma once

#include "../session/offline.hpp"
#include "../disk/disk.hpp"
#include <libtorrent/torrent_status.hpp>

namespace ito::native::torrent {

inline lt::session_params settings(ManagedDisk& disk, uint32_t limit)
{
    auto params = offline_settings(limit);
    namespace cat = lt::alert_category;
    params.settings.set_int(lt::settings_pack::alert_mask, cat::error | cat::storage | cat::status);
    disk.configure(params);
    return params;
}

struct Notices {
    bool priority = false;
    bool paused = false;
    bool loss = false;
};

class Observations {
    uint64_t loss_epoch_ = 0;
    uint64_t reconciled_ = 0;
    unsigned stats_ = 0;

public:
    uint64_t loss_epoch() const { return loss_epoch_; }
    bool incomplete() const { return loss_epoch_ != reconciled_; }
    void verified() { reconciled_ = loss_epoch_; }
    bool diagnostics_pending() const { return stats_ != 0; }

    uint32_t post(lt::session& backend)
    {
        if (stats_ == ITO_LT_MAX_REQUESTS) return ITO_LT_BUSY;
        ++stats_;
        backend.post_session_stats();
        return ITO_LT_OK;
    }

    bool capture(lt::session& backend, lt::torrent_handle const& handle, Notices& seen)
    {
        // This synchronous inventory fences prior stats and control posts.
        // The reply count is bounded even when some replies have been lost.
        auto const current = backend.get_torrents();
        if (current.size() != 1 || current.front() != handle) return false;
        std::vector<lt::alert*> borrowed;
        backend.pop_alerts(&borrowed);
        stats_ = 0;
        for (auto const* alert : borrowed) {
            if (lt::alert_cast<lt::alerts_dropped_alert>(alert)) {
                if (loss_epoch_ == UINT64_MAX) return false;
                ++loss_epoch_;
                seen.loss = true;
                continue;
            }
            if (lt::alert_cast<lt::session_error_alert>(alert)
                || lt::alert_cast<lt::listen_failed_alert>(alert)) return false;
            auto const* item = dynamic_cast<lt::torrent_alert const*>(alert);
            if (!item) continue;
            if (item->handle != handle || lt::alert_cast<lt::file_error_alert>(alert)
                || lt::alert_cast<lt::torrent_error_alert>(alert)) return false;
            if (auto const* reply = lt::alert_cast<lt::file_prio_alert>(alert)) {
                if (reply->error || seen.priority) return false;
                seen.priority = true;
            }
            if (lt::alert_cast<lt::torrent_paused_alert>(alert)) seen.paused = true;
        }
        return true;
    }
};

class Motion {
    enum class Phase { running, pausing, flushing, paused, resuming };
    Phase phase_ = Phase::running;
public:
    bool running() const { return phase_ == Phase::running; }
    bool paused() const { return phase_ == Phase::paused; }
    bool stable() const { return running() || paused(); }

    uint32_t request(lt::torrent_handle const& handle, bool pause)
    {
        if (!stable()) return ITO_LT_BUSY;
        if (paused() == pause) return ITO_LT_OK;
        phase_ = pause ? Phase::pausing : Phase::resuming;
        if (pause) handle.pause();
        else handle.resume();
        return ITO_LT_OK;
    }

    bool observe(bool stopped, bool idle, bool notified, bool survey)
    {
        if (phase_ == Phase::pausing && (notified || survey)) phase_ = Phase::flushing;
        if (phase_ == Phase::flushing && stopped && idle) phase_ = Phase::paused;
        if (phase_ == Phase::resuming && !stopped) phase_ = Phase::running;
        return !stable() || stopped == paused();
    }
};
}
