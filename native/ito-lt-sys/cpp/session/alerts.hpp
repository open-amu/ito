// pop_alerts borrows the upstream queue until the next pop. Copy every
// relevant field and detect loss before publishing the very first page.
#pragma once

#include "ito_lt.h"
#include <libtorrent/alert_types.hpp>
#include <libtorrent/session_handle.hpp>
#include <libtorrent/session_stats.hpp>
#include <algorithm>
#include <array>
#include <stdexcept>
#include <vector>

namespace ito::native {

// One serialized session owns at most 64 requested samples, counting
// both upstream work and undelivered copies. The upstream queue appends
// a single aggregate loss report per pop. Close discards both queues.
class Alerts {
    std::array<ito_lt_alert, ITO_LT_MAX_REQUESTS + 1> copied_{};
    uint32_t first_ = 0;
    uint32_t end_ = 0;
    uint32_t outstanding_ = 0;
    uint64_t sequence_ = 0;
    uint64_t loss_epoch_ = 0;
    bool failed_ = false;
    int const metric_ = lt::find_metric_idx("net.recv_payload_bytes");

    bool capture(lt::session_handle& session)
    {
        first_ = end_ = 0;
        std::vector<lt::alert*> borrowed;
        // Let the upstream producer allocate only when alerts exist.
        // Its first post can additionally produce one stats header.
        session.pop_alerts(&borrowed);
        if (borrowed.size() > copied_.size() + 1) return false;
        uint32_t samples = 0;
        for (auto const* alert : borrowed) {
            if (lt::alert_cast<lt::session_stats_header_alert>(alert)) continue;
            if (end_ == copied_.size() || sequence_ == UINT64_MAX) return false;
            if (auto const* stats = lt::alert_cast<lt::session_stats_alert>(alert)) {
                auto const counters = stats->counters();
                if (++samples > outstanding_ || metric_ >= counters.size()
                    || counters[metric_] < 0) return false;
                auto const bytes = static_cast<uint64_t>(counters[metric_]);
                copied_[end_++] = {++sequence_, bytes, ITO_LT_STATS, 0};
            } else if (lt::alert_cast<lt::alerts_dropped_alert>(alert)) {
                if (loss_epoch_ == UINT64_MAX) return false;
                ++loss_epoch_;
                copied_[end_++] = {++sequence_, 0, ITO_LT_DROPPED, 0};
            } else {
                // The offline session admits no unsolicited categories.
                return false;
            }
        }
        return true;
    }

    uint32_t fail() noexcept
    {
        failed_ = true;
        return ITO_LT_FAILED;
    }

public:
    Alerts()
    {
        if (metric_ < 0) throw std::runtime_error("missing payload counter");
    }

    uint32_t post(lt::session_handle& session) noexcept
    {
        // After loss, libtorrent reports affected categories but cannot
        // tell us how many of the outstanding requests were discarded.
        if (failed_ || loss_epoch_ != 0) return ITO_LT_FAILED;
        if (outstanding_ == ITO_LT_MAX_REQUESTS) return ITO_LT_BUSY;
        try {
            session.post_session_stats();
            ++outstanding_;
            return ITO_LT_OK;
        } catch (...) {
            return fail();
        }
    }

    uint32_t poll(lt::session_handle& session, ito_lt_alert* alerts, uint32_t capacity,
                  ito_lt_batch& batch) noexcept
    {
        if (failed_) return ITO_LT_FAILED;
        try {
            if (first_ == end_ && !capture(session)) return fail();
        } catch (...) {
            return fail();
        }
        auto const count = std::min(capacity, end_ - first_);
        for (uint32_t i = 0; i < count; ++i) {
            alerts[i] = copied_[first_++];
            if (alerts[i].kind == ITO_LT_STATS) --outstanding_;
        }
        batch = {loss_epoch_, count, first_ < end_ ? 1u : 0u};
        return ITO_LT_OK;
    }
};
}
