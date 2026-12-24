// libtorrent labels read replies by piece only. Keep each slot exclusive
// until a disk and alert fence rules out a late reply.
#pragma once

#include "read_health.hpp"
#include "../disk/upload.hpp"
#include "ito_lt.h"
#include <libtorrent/alert_types.hpp>
#include <libtorrent/torrent_info.hpp>
#include <algorithm>
#include <cstring>
#include <variant>
#include <vector>

namespace ito::native::torrent {
class Reads {
    struct Waiting { int deadline; };
    struct Reading {};
    struct Draining {
        disk::PlaybackStats::Time start;
        bool replied = false;
    };
    struct Failed {};
    struct Available { boost::shared_array<char> bytes; uint32_t size; };
    struct Slot {
        uint64_t request;
        lt::piece_index_t piece;
        uint32_t length;
        std::variant<Waiting, Reading, Draining, Failed, Available> phase;
    };

    // At most eight reservations totalling 8 MiB, including retired I/O.
    // Only the session owner mutates them or consumes an owned alert buffer.
    ReadHealth health_;
    disk::PlaybackStats stats_;
    std::vector<Slot> slots_;
    uint64_t latest_ = 0;
    bool borrowed_ = false;

    static void restore(lt::torrent_handle const& handle, lt::piece_index_t piece)
    {
        handle.reset_piece_deadline(piece);
        // libtorrent drops a time-critical piece to low_priority. All
        // selected pieces in this bridge start at the default priority.
        handle.piece_priority(piece, lt::default_priority);
    }

    static bool draining(Slot const& slot)
    {
        return std::holds_alternative<Draining>(slot.phase);
    }

public:
    disk::PlaybackStats& statistics() { return stats_; }
    ReadHealth const& health() const { return health_; }
    void reset_health() { health_ = {}; }
    void invalidate(lt::piece_index_t piece, int count)
    {
        health_.invalidate(piece, count);
    }

    uint32_t request(lt::torrent_handle const& handle, uint64_t request,
                     lt::piece_index_t piece, uint32_t length, int deadline)
    {
        uint32_t remaining = ITO_LT_MAX_READ_BYTES;
        bool occupied = false;
        for (auto& slot : slots_) {
            if (slot.request == request) {
                if (draining(slot)) return ITO_LT_STALE;
                if (slot.piece != piece) return ITO_LT_INVALID;
                if (auto* pending = std::get_if<Waiting>(&slot.phase)) {
                    pending->deadline = deadline;
                    if (!handle.have_piece(piece)) handle.set_piece_deadline(piece, deadline);
                }
                return ITO_LT_OK;
            }
            if (slot.piece == piece) occupied = true;
            remaining -= slot.length;
        }
        if (request <= latest_) return ITO_LT_STALE;
        if (occupied || length > remaining || slots_.size() == ITO_LT_MAX_READ_REQUESTS)
            return ITO_LT_BUSY;
        if (health_.suspect(piece)) {
            // A fresh request gets its own terminal result. Never issue
            // more I/O against a piece the old picker still claims to own.
            slots_.push_back({request, piece, length, Failed{}});
            latest_ = request;
            return ITO_LT_OK;
        }
        slots_.push_back({request, piece, length, Waiting{deadline}});
        latest_ = request;
        handle.set_piece_deadline(piece, deadline);
        advance(handle);
        return ITO_LT_OK;
    }

    void advance(lt::torrent_handle const& handle)
    {
        if (borrowed_) return;
        for (auto& slot : slots_) {
            auto* pending = std::get_if<Waiting>(&slot.phase);
            if (!pending || !handle.have_piece(slot.piece)) continue;
            // Updating a flagged deadline after completion would enqueue
            // another read. Promote exactly once, after the picker has it.
            restore(handle, slot.piece);
            handle.set_piece_deadline(slot.piece, pending->deadline,
                                      lt::torrent_handle::alert_when_available);
            slot.phase = Reading{};
        }
    }

    void cancel(lt::torrent_handle const& handle, uint64_t request = 0)
    {
        for (auto it = slots_.begin(); it != slots_.end();) {
            if (request && it->request != request) {
                ++it;
                continue;
            }
            if (std::holds_alternative<Waiting>(it->phase)) restore(handle, it->piece);
            if (std::holds_alternative<Reading>(it->phase)) it->phase = Draining{stats_.retire()};
            if (draining(*it)) ++it;
            else it = slots_.erase(it);
        }
    }

    // pop_alerts retires the previous batch only on a nonempty pop. Do
    // not allocate another upstream buffer until that reference is gone.
    void rotated() { borrowed_ = false; }
    bool borrowed() const { return borrowed_; }

    bool receive(lt::read_piece_alert const& reply, lt::torrent_info const& metadata,
                 disk::ReadProof const& proof)
    {
        borrowed_ = true;
        for (auto& slot : slots_) {
            if (slot.piece != reply.piece) continue;
            if (auto* retired = std::get_if<Draining>(&slot.phase)) {
                if (retired->replied) return false;
                retired->replied = true;
                return true;
            }
            if (!std::holds_alternative<Reading>(slot.phase)) return false;
            if (!health_.verify(reply, slot.length, metadata, proof, stats_.active())) {
                slot.phase = Failed{};
                return true;
            }
            slot.phase = Available{reply.buffer, static_cast<uint32_t>(reply.size)};
            return true;
        }
        return false;
    }

    bool pending() const
    {
        return awaiting_reply() || std::any_of(slots_.begin(), slots_.end(), draining);
    }

    bool needs_advance() const
    {
        return !borrowed_ && std::any_of(slots_.begin(), slots_.end(),
            [](Slot const& slot) { return std::holds_alternative<Waiting>(slot.phase); });
    }

    bool awaiting_reply() const
    {
        return std::any_of(slots_.begin(), slots_.end(), [](Slot const& slot) {
            return std::holds_alternative<Reading>(slot.phase);
        });
    }

    // Only a fence retires slots. A matching reply suffices even when
    // unrelated uploads keep the disk busy. Without it we need the
    // stronger proof that no callbacks were outstanding before the pop.
    void drained(bool settled)
    {
        slots_.erase(std::remove_if(slots_.begin(), slots_.end(), [&](Slot const& slot) {
            auto const* retired = std::get_if<Draining>(&slot.phase);
            if (!retired || (!retired->replied && !settled)) return false;
            stats_.drained(retired->start);
            return true;
        }), slots_.end());
    }

    uint32_t poll(uint64_t request, uint8_t* bytes, uint32_t capacity, uint32_t& length,
                  disk::Upload const& upload)
    {
        for (auto it = slots_.begin(); it != slots_.end(); ++it) {
            if (it->request != request || draining(*it)) continue;
            auto const* ready = std::get_if<Available>(&it->phase);
            // A verified buffer can outlive an upload fault. Check again
            // on the copy even if the earlier length probe succeeded.
            if (std::holds_alternative<Failed>(it->phase)
                || (ready && (health_.suspect(it->piece)
                    || upload.status().suspect == static_cast<int>(it->piece)))) {
                slots_.erase(it);
                return ITO_LT_PIECE_RECHECK_REQUIRED;
            }
            if (!bytes) {
                length = ready ? it->length : 0;
                return ITO_LT_OK;
            }
            if (!ready) return ITO_LT_BUSY;
            if (it->length != capacity) return ITO_LT_INVALID;
            std::memcpy(bytes, ready->bytes.get(), ready->size);
            // Only v2-only pieces can omit their synthetic padding.
            std::fill(bytes + ready->size, bytes + capacity, 0);
            length = capacity;
            slots_.erase(it);
            return ITO_LT_OK;
        }
        return ITO_LT_STALE;
    }
};
}
