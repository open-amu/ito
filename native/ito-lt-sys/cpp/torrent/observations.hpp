// Each pull consumes the upstream borrow synchronously. A lost batch can
// revoke evidence immediately but cannot serve as its own replacement.
#pragma once

#include "../session/offline.hpp"
#include "../disk/disk.hpp"
#include "reads.hpp"
#include "source.hpp"
#include <boost/asio/error.hpp>
#include <libtorrent/torrent_status.hpp>
#include <algorithm>
#include <stdexcept>
#include <utility>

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
    // A collection can consume a notice but cannot reconcile it. Retain
    // just these flags until the next fenced pop on the same owner.
    Notices carried_;

public:
    enum class Batch { replies, changed, failed };

private:
    // Only the immediate, fenced rollback of this exact endpoint may
    // consume its bind failure. All other listener alerts stay fatal.
    static bool refused_bind(lt::listen_failed_alert const& error, ito_lt_listener& pending)
    {
        if (!pending.port || error.port != int(pending.port)) return false;
        bool const tcp = error.socket_type == lt::socket_type_t::tcp;
        if (!tcp && error.socket_type != lt::socket_type_t::utp) return false;
        if (error.op != lt::operation_t::sock_bind
            && !(tcp && error.op == lt::operation_t::sock_listen)) return false;
        if (error.error != boost::asio::error::address_in_use
#ifdef _WIN32
            // An existing exclusive Windows listener can refuse another bind this way.
            && error.error != boost::asio::error::access_denied
#endif
            && error.error != boost::system::errc::address_not_available) return false;
        // setup_listener stops at the first failed operation in each family.
        if (error.address.is_v4()) {
            if (!pending.address || error.address.to_v4() != lt::address_v4(pending.address)) return false;
            pending.address = 0;
            return true;
        }
        auto const ip = error.address.to_v6();
        auto const bytes = ip.to_bytes();
        if (ip.is_unspecified() || ip.scope_id()
            || !std::equal(bytes.begin(), bytes.end(), pending.ipv6)) return false;
        std::fill_n(pending.ipv6, bytes.size(), uint8_t{0});
        return true;
    }

    Batch pop(lt::session& backend, Source const& source, ManagedDisk const& disk, Notices& seen,
              ito_lt_listener const* refused = nullptr)
    {
        std::vector<lt::alert*> borrowed;
        backend.pop_alerts(&borrowed);
        if (borrowed.empty()) return Batch::replies;
        reads_.rotated();
        auto pending = refused ? *refused : ito_lt_listener{};
        auto batch = Batch::replies;
        for (auto const* alert : borrowed) {
            if (lt::alert_cast<lt::session_stats_alert>(alert)) continue;
            auto const* reply = lt::alert_cast<lt::read_piece_alert>(alert);
            if (!reply) batch = Batch::changed;
            if (lt::alert_cast<lt::alerts_dropped_alert>(alert)) {
                seen.loss = true;
                continue;
            }
            if (lt::alert_cast<lt::session_error_alert>(alert)) return Batch::failed;
            if (auto const* failure = lt::alert_cast<lt::listen_failed_alert>(alert)) {
                if (!refused_bind(*failure, pending)) return Batch::failed;
                continue;
            }
            auto const* item = dynamic_cast<lt::torrent_alert const*>(alert);
            if (!item) continue;
            if (item->handle != source.handle() || lt::alert_cast<lt::file_error_alert>(alert)
                || lt::alert_cast<lt::torrent_error_alert>(alert)) return Batch::failed;
            if (reply) {
                auto const metadata = source.share_metadata();
                // Only admitted metadata can back a read, including for magnets.
                if (!metadata || !reads_.receive(*reply, *metadata, disk.proof())) return Batch::failed;
            } else if (auto const* priority = lt::alert_cast<lt::file_prio_alert>(alert)) {
                if (priority->error || seen.priority) return Batch::failed;
                seen.priority = true;
            }
            if (lt::alert_cast<lt::torrent_paused_alert>(alert)) seen.paused = true;
        }
        // A single stats reply ensures the next pop rotates the alert
        // allocator even if the torrent has no further activity.
        if (reads_.borrowed()) backend.post_session_stats();
        return batch;
    }

public:
    Reads& reads() { return reads_; }
    ReadHealth const& health() const { return reads_.health(); }
    bool reading() const { return reads_.pending(); }
    uint64_t loss_epoch() const { return loss_epoch_; }
    bool incomplete() const { return loss_epoch_ != reconciled_; }
    void verified() { reconciled_ = loss_epoch_; }
    bool diagnostics_pending() const { return stats_ != 0; }

    void verify_startup(lt::session& backend, Source const& source, ManagedDisk const& disk)
    {
        // Both transport modes have fenced the worker. Even with no
        // listeners, interface enumeration can already have failed.
        // Reject missing evidence while the slot is still unpublished.
        Notices seen;
        if (pop(backend, source, disk, seen) == Batch::failed || seen.loss)
            throw std::runtime_error("unverified worker startup");
    }

    uint32_t post(lt::session& backend)
    {
        if (stats_ == ITO_LT_MAX_REQUESTS) return ITO_LT_BUSY;
        ++stats_;
        backend.post_session_stats();
        return ITO_LT_OK;
    }

    Batch collect(lt::session& backend, Source const& source, ManagedDisk const& disk,
                  ito_lt_listener const* refused = nullptr)
    {
        bool const settled = disk.idle();
        auto const batch = pop(backend, source, disk, carried_, refused);
        if (batch != Batch::replies) return batch;
        if (source.known()) reads_.complete(disk, source.metadata().num_pieces());
        // A piece read may still be queued. Only a fence can prove loss
        // or advance cold reads that need a synchronous picker query.
        if ((settled && reads_.awaiting_reply()) || reads_.needs_advance()
            || health().needs_recheck()) return Batch::changed;
        return Batch::replies;
    }

    bool capture(lt::session& backend, Source const& source,
                 ManagedDisk const& disk, Notices& seen)
    {
        // This synchronous inventory fences prior stats and control posts.
        // The reply count is bounded even when some replies have been lost.
        auto const current = backend.get_torrents();
        if (current.size() != 1 || current.front() != source.handle()) return false;
        seen = std::exchange(carried_, {});
        bool const settled = disk.idle();
        if (pop(backend, source, disk, seen) == Batch::failed) return false;
        stats_ = 0;
        if (source.known()) reads_.complete(disk, source.metadata().num_pieces());
        // Even the loss notice can be dropped. With no callbacks left
        // at the fence a missing read result cannot arrive in a later pop.
        if (settled && reads_.awaiting_reply()) seen.loss = true;
        if (seen.loss) {
            if (loss_epoch_ == UINT64_MAX) return false;
            ++loss_epoch_;
            reads_.cancel(source.handle());
        }
        reads_.drained(settled);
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
