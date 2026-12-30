// Compare one piece per read with Ito's largest aligned read window.
// Download alone leaves the picker running without deadlines or extra reads.
#pragma once

#include "../verify.hpp"
#include "../../../include/ito_lt.h"
#include <libtorrent/alert_types.hpp>
#include <algorithm>
#include <iostream>
#include <vector>

namespace playback::cancels {
class Sequential {
    enum class Phase { missing, reading };
    struct Slot {
        lt::piece_index_t piece;
        Phase phase;
    };
    static constexpr auto timeout = std::chrono::seconds(20);
    lt::torrent_handle handle_;
    Verifier verifier_;
    int const width_;
    std::size_t const count_;
    std::size_t const window_;
    // A held piece still occupies one of the receiver's eight slots until
    // its read alert verifies. Failed trials tear down the entire session.
    std::vector<Slot> slots_;
    std::size_t next_ = 0;
    std::size_t deadlines_ = 0;
    std::size_t peak_slots_ = 0;
    std::size_t peak_deadlines_ = 0;
    std::vector<int64_t> waits_;
    Clock::time_point start_;

    std::size_t window_end() const { return (waits_.size() + 1) * window_; }

    void issue(lt::piece_index_t piece)
    {
        if (handle_.have_piece(piece)) {
            handle_.read_piece(piece);
            slots_.push_back({piece, Phase::reading});
            return;
        }
        // Refill shares the original seek deadline, even for the last
        // batch of a 32-piece window. Never request an automatic read.
        auto const left = start_ + timeout - Clock::now();
        require(left > Clock::duration::zero());
        auto const ms = std::chrono::duration_cast<std::chrono::milliseconds>(left).count();
        handle_.set_piece_deadline(piece, std::max(1, static_cast<int>(ms)));
        ++deadlines_;
        slots_.push_back({piece, Phase::missing});
    }

public:
    Sequential(lt::torrent_handle handle, int width, std::string_view role)
        : handle_(handle), verifier_(handle), width_(width),
          count_(role == "download" ? 0 : length / width),
          window_(role == "window" ? ITO_LT_MAX_READ_BYTES / width : 1)
    {
        require(role == "download" || role == "playback" || role == "window");
        require(window_ > 0 && count_ % window_ == 0);
        slots_.reserve(ITO_LT_MAX_READ_REQUESTS);
        waits_.reserve(count_ / window_);
    }

    bool done() const { return waits_.size() == count_ / window_; }

    void advance()
    {
        if (done()) return;
        if (next_ == waits_.size() * window_) start_ = Clock::now();
        require(Clock::now() < start_ + timeout);
        for (auto& slot : slots_) {
            if (slot.phase == Phase::reading || !handle_.have_piece(slot.piece)) continue;
            // Match the bridge's restoration on possession before the
            // one explicit read that supplies the verification buffer.
            handle_.reset_piece_deadline(slot.piece);
            handle_.piece_priority(slot.piece, lt::default_priority);
            handle_.read_piece(slot.piece);
            slot.phase = Phase::reading;
        }
        while (next_ < window_end() && slots_.size() < ITO_LT_MAX_READ_REQUESTS) {
            issue(lt::piece_index_t{static_cast<int>(next_)});
            ++next_;
        }
        std::size_t const missing = std::count_if(slots_.begin(), slots_.end(),
            [](Slot const& slot) { return slot.phase == Phase::missing; });
        peak_slots_ = std::max(peak_slots_, slots_.size());
        peak_deadlines_ = std::max(peak_deadlines_, missing);
    }

    void accept(lt::read_piece_alert const& reply)
    {
        auto const slot = std::find_if(slots_.begin(), slots_.end(),
            [&](Slot const& item) { return item.piece == reply.piece; });
        require(slot != slots_.end() && slot->phase == Phase::reading && reply.handle == handle_
                && !reply.error && reply.buffer && reply.size == width_
                && verifier_.matches(reply.piece, reply.buffer.get(), width_));
        slots_.erase(slot);
        auto const delay = Clock::now() - start_;
        require(delay < timeout);
        // Out-of-order completions free slots, but no prefix is deliverable.
        if (slots_.empty() && next_ == window_end())
            waits_.push_back(std::chrono::duration_cast<std::chrono::microseconds>(delay).count());
    }

    void report() const
    {
        require(done() && slots_.empty() && next_ == count_);
        std::cout << ",\"deadlines\":" << deadlines_ << ",\"held\":" << count_ - deadlines_
                  << ",\"peak_slots\":" << peak_slots_ << ",\"peak_deadlines\":" << peak_deadlines_
                  << ",\"wait_us\":[";
        for (std::size_t i = 0; i < waits_.size(); ++i) std::cout << (i ? "," : "") << waits_[i];
        std::cout << "]";
    }
};
}
