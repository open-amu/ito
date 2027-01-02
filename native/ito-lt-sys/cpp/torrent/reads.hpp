// libtorrent labels read replies by piece only. Keep each slot exclusive
// until a disk and alert fence rules out a late reply.
#pragma once

#include "read_reply.hpp"
#include "stream.hpp"
#include "ito_lt.h"
#include <libtorrent/alert_types.hpp>
#include <libtorrent/torrent_info.hpp>
#include <algorithm>
#include <variant>
#include <vector>

namespace ito::native::torrent {
class Reads {
    struct Waiting {
        bool scheduled;
        void restore(lt::torrent_handle const& handle, lt::piece_index_t piece,
                     lt::download_priority_t baseline) const
        {
            if (!scheduled) return;
            // Removing a deadline can drop a selected piece to low priority.
            handle.reset_piece_deadline(piece);
            handle.piece_priority(piece, baseline);
        }
    };
    struct Reading {};
    struct Draining {
        disk::PlaybackStats::Time start;
        bool replied = false;
    };
    struct Slot {
        uint64_t request;
        lt::piece_index_t piece;
        uint32_t length;
        std::variant<Waiting, Reading, Draining, ReadReply> phase;
        uint32_t start = 0;
        bool sliced = false;
        std::shared_ptr<Stream> stream{};
    };

    // At most eight reservations totalling 8 MiB, including retired I/O.
    // Only the session owner mutates them or consumes an owned alert buffer.
    ReadHealth health_;
    disk::PlaybackStats stats_;
    std::vector<Slot> slots_;
    // Only for an active preference. At most one bit per torrent piece.
    std::vector<bool> preferred_;
    // One authenticated digest table, reused only by the same picker.
    std::shared_ptr<Stream> retained_;
    uint64_t latest_ = 0;
    bool borrowed_ = false;

    static bool draining(Slot const& slot)
    {
        return std::holds_alternative<Draining>(slot.phase);
    }

public:
    static constexpr lt::download_priority_t first{6};
    lt::download_priority_t baseline(lt::piece_index_t piece) const
    {
        return !preferred_.empty() && preferred_.at(static_cast<int>(piece))
            ? first : lt::default_priority;
    }
    void prefer(std::vector<bool> preferred) { preferred_ = std::move(preferred); }

    template<class Priorities>
    void keep_deadlines(Priorities& priorities) const
    {
        for (auto const& slot : slots_) {
            auto const* waiting = std::get_if<Waiting>(&slot.phase);
            if (waiting && waiting->scheduled) priorities[slot.piece] = lt::top_priority;
        }
    }

    disk::PlaybackStats& statistics() { return stats_; }
    ReadHealth const& health() const { return health_; }
    void reset_health() { health_ = {}; retained_.reset(); }
    void invalidate(lt::piece_index_t piece, int count)
    {
        retained_.reset();
        health_.invalidate(piece, count);
    }

    uint32_t request(lt::torrent_handle const& handle, uint64_t request,
                     lt::piece_index_t piece, uint32_t logical, int deadline,
                     uint32_t start = 0, uint32_t count = 0)
    {
        if (count > ITO_LT_MAX_READ_BYTES || start > logical || count > logical - start
            || (!count && (start || logical > ITO_LT_CACHED_PIECE))) return ITO_LT_INVALID;
        auto const length = count ? count : logical;
        uint32_t remaining = ITO_LT_MAX_READ_BYTES;
        bool occupied = false;
        for (auto& slot : slots_) {
            if (slot.request == request) {
                if (draining(slot)) return ITO_LT_STALE;
                if (slot.piece != piece || slot.start != start || slot.length != length
                    || slot.sliced != bool(count)) return ITO_LT_INVALID;
                if (auto* pending = std::get_if<Waiting>(&slot.phase)) {
                    if (!handle.have_piece(piece)) {
                        handle.set_piece_deadline(piece, deadline);
                        pending->scheduled = true;
                    }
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
            slots_.push_back({request, piece, length, ReadReply::failed(), start, bool(count)});
            latest_ = request;
            return ITO_LT_OK;
        }
        // Only a deadline can preempt requests already in the peer queue.
        // An unflagged deadline never posts an unsolicited read on completion.
        bool const missing = !handle.have_piece(piece);
        if (missing || borrowed_ || count) {
            slots_.push_back({request, piece, length, Waiting{missing}, start, bool(count)});
            if (missing) handle.set_piece_deadline(piece, deadline);
        } else {
            slots_.push_back({request, piece, length, Reading{}});
            handle.read_piece(piece);
        }
        latest_ = request;
        return ITO_LT_OK;
    }

    void advance(lt::torrent_handle const& handle, lt::session& session,
                 std::shared_ptr<lt::torrent_info const> const& metadata, ManagedDisk const& disk)
    {
        for (auto& slot : slots_) {
            auto* pending = std::get_if<Waiting>(&slot.phase);
            if (!pending || borrowed_ || !handle.have_piece(slot.piece)) continue;
            pending->restore(handle, slot.piece, baseline(slot.piece));
            if (slot.sliced) {
                auto const epoch = disk.clear_epoch();
                auto const reuse = retained_ && retained_->piece == slot.piece
                    && retained_->epoch == epoch && !health_.suspect(slot.piece);
                slot.stream = std::make_shared<Stream>(slot.piece, slot.start, slot.length,
                    epoch, reuse ? retained_->proof : nullptr);
                retained_.reset();
                Stream::issue(slot.stream, session, handle, metadata);
                slot.phase = Reading{};
                continue;
            }
            // Request one read_piece_alert. Losing the piece between this
            // check and the read must not install a time-critical deadline.
            handle.read_piece(slot.piece);
            slot.phase = Reading{};
        }
    }

    void cancel(lt::torrent_handle const& handle, uint64_t request = 0)
    {
        retained_.reset();
        for (auto it = slots_.begin(); it != slots_.end();) {
            if (request && it->request != request) {
                ++it;
                continue;
            }
            if (auto* pending = std::get_if<Waiting>(&it->phase))
                pending->restore(handle, it->piece, baseline(it->piece));
            if (it->stream) it->stream->cancel();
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
            if (slot.sliced) return false;
            if (auto* retired = std::get_if<Draining>(&slot.phase)) {
                if (retired->replied) return false;
                retired->replied = true;
                return true;
            }
            if (!std::holds_alternative<Reading>(slot.phase)) return false;
            slot.phase = ReadReply::verify(reply, slot.length, metadata, proof, health_, stats_.active());
            return true;
        }
        return false;
    }

    bool pending() const
    {
        return std::any_of(slots_.begin(), slots_.end(), [](Slot const& slot) {
            return draining(slot) || std::holds_alternative<Reading>(slot.phase);
        });
    }

    bool needs_advance() const
    {
        return !borrowed_ && std::any_of(slots_.begin(), slots_.end(),
            [](Slot const& slot) { return std::holds_alternative<Waiting>(slot.phase); });
    }

    bool awaiting_reply() const
    {
        return std::any_of(slots_.begin(), slots_.end(), [](Slot const& slot) {
            return !slot.sliced && std::holds_alternative<Reading>(slot.phase);
        });
    }

    // Only a fence retires slots. A matching reply suffices even when
    // unrelated uploads keep the disk busy. Without it we need the
    // stronger proof that no callbacks were outstanding before the pop.
    void drained(bool settled)
    {
        slots_.erase(std::remove_if(slots_.begin(), slots_.end(), [&](Slot const& slot) {
            auto const* retired = std::get_if<Draining>(&slot.phase);
            if (!retired) return false;
            if (slot.stream ? !slot.stream->done() : (!retired->replied && !settled)) return false;
            stats_.drained(retired->start);
            return true;
        }), slots_.end());
    }

    void complete(ManagedDisk const& disk, int pieces)
    {
        for (auto& slot : slots_) {
            auto const& stream = slot.stream;
            if (!stream || !std::holds_alternative<Reading>(slot.phase) || !stream->done()) continue;
            if (!stream->present() || stream->epoch != disk.clear_epoch()) {
                slot.phase = Waiting{false};
                slot.stream.reset();
            } else if (!stream->verified()) {
                invalidate(slot.piece, pieces);
                slot.phase = ReadReply::failed();
            } else {
                slot.phase = ReadReply::slice(stream->release());
                retained_ = stream;
            }
        }
    }

    uint32_t poll(uint64_t request, uint8_t* bytes, uint32_t capacity, uint32_t& length,
                  ManagedDisk const& disk, lt::torrent_handle const& handle)
    {
        for (auto it = slots_.begin(); it != slots_.end(); ++it) {
            if (it->request != request || draining(*it)) continue;
            auto const* reply = std::get_if<ReadReply>(&it->phase);
            if (!reply) {
                if (bytes) return ITO_LT_BUSY;
                length = 0;
                return ITO_LT_OK;
            }
            if (it->stream && !health_.suspect(it->piece)
                && (it->stream->epoch != disk.clear_epoch() || !handle.have_piece(it->piece))) {
                it->phase = Waiting{false};
                it->stream.reset();
                return ITO_LT_BUSY;
            }
            auto const status = reply->poll(it->piece, it->length, health_, disk.upload(), bytes, capacity, length);
            if (status == ITO_LT_PIECE_RECHECK_REQUIRED || (status == ITO_LT_OK && bytes))
                slots_.erase(it);
            return status;
        }
        return ITO_LT_STALE;
    }
};
}
