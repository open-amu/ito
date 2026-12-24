// One authorization per picker. Holds outlive the disk callback while
// libtorrent owns the send buffer. Revocation invalidates every old hold,
// including one racing a later grant for the same selected files.
#pragma once

#include "ito_lt.h"
#include <libtorrent/torrent_info.hpp>
#include <libtorrent/peer_request.hpp>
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

    // The worker alone fills the bytes. Every block handed to
    // a peer gets its own copy, so a replacement never retains two pieces.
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
    std::shared_ptr<Piece> recent_;
    unsigned pending_ = 0;
    uint64_t rejected_ = 0;
    int suspect_ = -1;
    bool disconnect_ = false;

public:
    Status status() const
    {
        std::lock_guard lock(gate_);
        return {bool(permission_), pending_, rejected_, suspect_, permission_};
    }

    bool enable(Grant grant)
    {
        std::lock_guard lock(gate_);
        if (suspect_ >= 0 || (!permission_ && pending_)) return false;
        if (!permission_) permission_ = std::make_shared<Grant>(std::move(grant));
        return true;
    }

    bool revoke()
    {
        std::lock_guard lock(gate_);
        bool const active = bool(permission_) || disconnect_;
        disconnect_ = false;
        permission_.reset();
        recent_.reset();
        return active;
    }

    void reset()
    {
        std::lock_guard lock(gate_);
        permission_.reset();
        recent_.reset();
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
    bool copy(Permission const& held, lt::peer_request const& request, char* bytes) const
    {
        std::lock_guard lock(gate_);
        if (!held || held != permission_ || !recent_ || recent_->index != request.piece
            || recent_->verified.empty()) return false;
        std::memcpy(bytes, recent_->verified.data() + request.start, request.length);
        return true;
    }

    std::shared_ptr<Piece> lookup(Permission const& held, lt::piece_index_t index)
    {
        std::lock_guard lock(gate_);
        if (!held || held != permission_) return {};
        if (!recent_ || recent_->index != index) recent_ = std::make_shared<Piece>(index);
        return recent_;
    }

    // A foreground write to the piece being read also invalidates an
    // unfinished fill. Never interpret that interruption as media damage.
    void invalidate(lt::piece_index_t index)
    {
        std::lock_guard lock(gate_);
        if (recent_ && recent_->index == index) recent_.reset();
    }

    bool current(std::shared_ptr<Piece> const& piece) const
    {
        std::lock_guard lock(gate_);
        return piece && piece == recent_;
    }

    void fault(lt::piece_index_t piece)
    {
        std::lock_guard lock(gate_);
        permission_.reset();
        recent_.reset();
        disconnect_ = true;
        if (suspect_ < 0) suspect_ = static_cast<int>(piece);
    }
};
}
