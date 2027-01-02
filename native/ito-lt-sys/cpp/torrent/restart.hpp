// Restart authority is narrower than offline injection. A new picker
// accepts each candidate under its first selection and pause fence only.
#pragma once

#include "checkpoint.hpp"
#include <cstdint>
#include <variant>
#include <vector>

namespace ito::native::torrent {
class Restart {
    struct Unselected {};
    // One bit per manifest piece, including rejected submissions.
    struct Scan { std::vector<bool> consumed; };
    struct Closed {};
    std::variant<Unselected, Scan, Closed> phase_;
    CheckpointHashes hashes_;

public:
    void select(uint32_t count)
    {
        if (std::holds_alternative<Unselected>(phase_)) phase_ = Scan{std::vector<bool>(count)};
        else finish();
    }

    bool accepts(uint32_t index) const
    {
        auto const* scan = std::get_if<Scan>(&phase_);
        return scan && !scan->consumed.at(index);
    }

    bool scanning() const { return std::holds_alternative<Scan>(phase_); }

    // A failed hash must also consume the candidate. Never admit a second
    // copy from the same checkpoint, even after the disk clears the piece.
    void consume(uint32_t index) { std::get<Scan>(phase_).consumed.at(index) = true; }
    void finish()
    {
        phase_ = Closed{};
        hashes_ = {};
    }

    bool closed() const { return std::holds_alternative<Closed>(phase_); }
    CheckpointHashes& hashes() { return hashes_; }
};
}
