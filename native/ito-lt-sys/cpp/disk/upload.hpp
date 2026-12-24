// One authorization per picker. Holds outlive the disk callback while
// libtorrent owns the send buffer. Revocation invalidates every old hold,
// including one racing a later grant for the same selected files.
#pragma once

#include "ito_lt.h"
#include <libtorrent/torrent_info.hpp>
#include <libtorrent/peer_request.hpp>
#include <algorithm>
#include <array>
#include <cstring>
#include <mutex>
#include <memory>
#include <vector>

namespace ito::native::disk {
class Upload {
public:
    struct Grant {
        std::shared_ptr<lt::torrent_info const> metadata;
        std::vector<bool> selected;

        bool covers(lt::piece_index_t piece) const
        {
            auto const index = static_cast<unsigned>(static_cast<int>(piece));
            return index < selected.size() && selected[index];
        }
    };

    // The worker alone fills the bytes. A peer receives a private block,
    // so handing it off cannot pin an evicted piece.
    struct Piece {
        explicit Piece(lt::piece_index_t index) : index(index) {}
        lt::piece_index_t const index;
        std::vector<char> verified;
    };

    using Permission = std::shared_ptr<Grant const>;
    struct Status {
        bool enabled;
        unsigned pending;
        uint64_t rejected;
        int suspect;
        Permission permission;
    };

private:
    mutable std::mutex gate_;
    Permission permission_;
    // Per grant, most recent first, holes at the end. The single worker
    // reserves a slot before allocating the fill, including for a short
    // last piece. Revocation drops all slots and interrupts a partial fill.
    static constexpr int budget = 16 * 1024 * 1024;
    static constexpr int max_slots = 16;
    static_assert(budget / ITO_LT_MAX_PIECE >= 4);
    std::array<std::shared_ptr<Piece>, max_slots> recent_{};
    unsigned pending_ = 0;
    uint64_t rejected_ = 0;
    int suspect_ = -1;
    bool disconnect_ = false;

    auto locate(lt::piece_index_t index)
    {
        return std::find_if(recent_.begin(), recent_.end(),
            [index](auto const& entry) { return entry && entry->index == index; });
    }

    // Both the network shortcut and the worker update recency under gate_.
    // Moving handles preserves the identity checked after each host read.
    Piece* touch(lt::piece_index_t index)
    {
        auto const at = locate(index);
        if (at == recent_.end()) return nullptr;
        if (at != recent_.begin()) std::rotate(recent_.begin(), at, at + 1);
        return recent_.front().get();
    }

    void drop_grant()
    {
        permission_.reset();
        recent_ = {};
    }

public:
    Status status() const
    {
        std::lock_guard lock(gate_);
        return {bool(permission_), pending_, rejected_, suspect_, permission_};
    }

    bool enable(Grant grant)
    {
        std::lock_guard lock(gate_);
        if (!grant.metadata || grant.metadata->piece_length() <= 0
            || grant.metadata->piece_length() > ITO_LT_MAX_PIECE) return false;
        if (suspect_ >= 0 || (!permission_ && pending_)) return false;
        if (!permission_) permission_ = std::make_shared<Grant>(std::move(grant));
        return true;
    }

    bool revoke()
    {
        std::lock_guard lock(gate_);
        bool const active = bool(permission_) || disconnect_;
        disconnect_ = false;
        drop_grant();
        return active;
    }

    void reset()
    {
        std::lock_guard lock(gate_);
        drop_grant();
        suspect_ = -1;
        disconnect_ = false;
    }

    Permission acquire(lt::piece_index_t piece)
    {
        std::lock_guard lock(gate_);
        if (!permission_ || !permission_->covers(piece) || pending_ == ITO_LT_UPLOAD_JOBS) {
            if (rejected_ != UINT64_MAX) ++rejected_;
            return {};
        }
        ++pending_;
        return permission_;
    }

    void release()
    {
        std::lock_guard lock(gate_);
        --pending_;
    }

    bool valid(Permission const& held) const
    {
        std::lock_guard lock(gate_);
        return held && held == permission_;
    }

    // Jobs validates the range and holds the admission gate with no
    // outstanding worker jobs. Never hand a whole piece to the network.
    bool copy(Permission const& held, lt::peer_request const& request, char* bytes)
    {
        std::lock_guard lock(gate_);
        if (!held || held != permission_) return false;
        auto const* piece = touch(request.piece);
        if (!piece || piece->verified.empty()) return false;
        std::memcpy(bytes, piece->verified.data() + request.start, request.length);
        return true;
    }

    std::shared_ptr<Piece> lookup(Permission const& held, lt::piece_index_t index)
    {
        std::lock_guard lock(gate_);
        if (!held || held != permission_) return {};
        if (!touch(index)) {
            // Reserve a full slot even for a short tail. Only this prefix
            // can contain data until the entire grant is withdrawn.
            int const slots = std::min(max_slots, budget / held->metadata->piece_length());
            auto const last = recent_.begin() + slots - 1;
            *last = std::make_shared<Piece>(index);
            std::rotate(recent_.begin(), last, last + 1);
        }
        return recent_.front();
    }

    // A foreground write to the piece being read also invalidates an
    // unfinished fill. Never interpret that interruption as media damage.
    void invalidate(lt::piece_index_t index)
    {
        std::lock_guard lock(gate_);
        auto const at = locate(index);
        if (at == recent_.end()) return;
        at->reset();
        std::rotate(at, at + 1, recent_.end());
    }

    bool current(std::shared_ptr<Piece> const& piece) const
    {
        std::lock_guard lock(gate_);
        return piece && std::find(recent_.begin(), recent_.end(), piece) != recent_.end();
    }

    void fault(lt::piece_index_t piece)
    {
        std::lock_guard lock(gate_);
        drop_grant();
        disconnect_ = true;
        if (suspect_ < 0) suspect_ = static_cast<int>(piece);
    }
};
}
