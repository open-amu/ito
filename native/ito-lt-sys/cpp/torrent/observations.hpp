// Each pull consumes the upstream borrow synchronously. A lost batch can
// revoke evidence immediately but cannot serve as its own replacement.
#pragma once

#include "../session/offline.hpp"
#include "../disk/disk.hpp"
#include "reads.hpp"
#include <libtorrent/torrent_status.hpp>

namespace ito::native::torrent {

struct Notices {
    bool priority = false;
    bool paused = false;
    bool loss = false;
};

class Observations {
    uint64_t loss_epoch_ = 0;
    uint64_t reconciled_ = 0;
    unsigned stats_ = 0;
    Reads reads_;

public:
    Reads& reads() { return reads_; }
    ReadHealth const& health() const { return reads_.health(); }
    bool reading() const { return reads_.pending(); }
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

    bool capture(lt::session& backend, lt::torrent_handle const& handle,
                 std::shared_ptr<lt::torrent_info const> const& metadata,
                 ManagedDisk const& disk, Notices& seen)
    {
        // This synchronous inventory fences prior stats and control posts.
        // The reply count is bounded even when some replies have been lost.
        auto const current = backend.get_torrents();
        if (current.size() != 1 || current.front() != handle) return false;
        std::vector<lt::alert*> borrowed;
        bool const settled = disk.idle();
        backend.pop_alerts(&borrowed);
        if (!borrowed.empty()) reads_.rotated();
        stats_ = 0;
        for (auto const* alert : borrowed) {
            if (lt::alert_cast<lt::alerts_dropped_alert>(alert)) {
                seen.loss = true;
                continue;
            }
            if (lt::alert_cast<lt::session_error_alert>(alert)
                || lt::alert_cast<lt::listen_failed_alert>(alert)) return false;
            auto const* item = dynamic_cast<lt::torrent_alert const*>(alert);
            if (!item) continue;
            if (item->handle != handle || lt::alert_cast<lt::file_error_alert>(alert)
                || lt::alert_cast<lt::torrent_error_alert>(alert)) return false;
            if (auto const* reply = lt::alert_cast<lt::read_piece_alert>(alert)) {
                // Only admitted metadata can back a read, including for magnets.
                if (!metadata || !reads_.receive(*reply, *metadata, disk.proof())) return false;
            }
            if (auto const* reply = lt::alert_cast<lt::file_prio_alert>(alert)) {
                if (reply->error || seen.priority) return false;
                seen.priority = true;
            }
            if (lt::alert_cast<lt::torrent_paused_alert>(alert)) seen.paused = true;
        }
        // Even the loss notice can be dropped. With no callbacks left
        // at the fence a missing read result cannot arrive in a later pop.
        if (settled && reads_.awaiting_reply()) seen.loss = true;
        if (seen.loss) {
            if (loss_epoch_ == UINT64_MAX) return false;
            ++loss_epoch_;
            reads_.cancel(handle);
        }
        if (settled) reads_.drained();
        // A single stats reply ensures the next pop rotates the alert
        // allocator even if the torrent has no further activity.
        if (reads_.borrowed()) backend.post_session_stats();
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
