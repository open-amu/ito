// Restart authority is narrower than offline injection. A new picker
// accepts an ordered scan under its first selection and pause fence only.
#pragma once

#include "checkpoint.hpp"
#include <cstdint>
#include <variant>

namespace ito::native::torrent {
class Restart {
    struct Unselected {};
    struct Scan { uint32_t next; };
    struct Closed {};
    std::variant<Unselected, Scan, Closed> phase_;
    CheckpointHashes hashes_;

public:
    void select()
    {
        if (std::holds_alternative<Unselected>(phase_)) phase_ = Scan{0};
        else finish();
    }

    bool accepts(uint32_t index) const
    {
        auto const* scan = std::get_if<Scan>(&phase_);
        return scan && index >= scan->next;
    }

    // A failed hash must also consume the candidate. Never admit a second
    // copy from the same checkpoint, even after the disk clears the piece.
    void consume(uint32_t index) { phase_ = Scan{index + 1}; }
    void finish()
    {
        phase_ = Closed{};
        hashes_ = {};
    }

    bool closed() const { return std::holds_alternative<Closed>(phase_); }
    CheckpointHashes& hashes() { return hashes_; }
};
}
