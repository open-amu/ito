// One authorization per picker. Holds outlive the disk callback while
// libtorrent owns the send buffer. Revocation invalidates every old hold,
// including one racing a later grant for the same selected files.
#pragma once

#include "upload_preview.hpp"
#include <libtorrent/peer_request.hpp>
#include <cstring>
#include <mutex>
#include <memory>
#include <vector>

namespace ito::native::disk {
class Upload {
public:
    using Grant = UploadGrant;
    using Piece = UploadCache::Piece;
    using Permission = std::shared_ptr<Grant const>;
    using Preview = UploadPreview;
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
    UploadCache cache_;
    std::shared_ptr<Preview> preview_;
    unsigned pending_ = 0;
    uint64_t rejected_ = 0;
    int suspect_ = -1;
    bool disconnect_ = false;

    void drop_grant()
    {
        permission_.reset();
        cache_.clear();
    }

public:
    Status status() const
    {
        std::lock_guard lock(gate_);
        return {bool(permission_), pending_, rejected_, suspect_, permission_};
    }

    // A newly attached peer removes the single-connection guarantee.
    // It cannot inherit another peer's work, even with the same grant.
    Permission connected()
    {
        std::lock_guard lock(gate_);
        if (preview_) preview_->cancelled = true;
        return permission_;
    }

    void cancel_preview(std::weak_ptr<Preview const> const& hint)
    {
        std::lock_guard lock(gate_);
        if (preview_ && preview_ == hint.lock()) preview_->cancelled = true;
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

    // Jobs excludes all ordinary operations through completion. A preview
    // may fill another slot but cannot change verified bytes in this one.
    bool copy(Permission const& held, lt::peer_request const& request, char* bytes)
    {
        std::lock_guard lock(gate_);
        if (!held || held != permission_) return false;
        if (preview_ && preview_->blocks(request.piece)) return false;
        auto const* piece = cache_.touch(request.piece);
        if (!piece || piece->verified.empty()) return false;
        std::memcpy(bytes, piece->verified.data() + request.start, request.length);
        return true;
    }

    // The worker has already validated the slice. Withdrawal and copying
    // compete under the same lock, just like an ordinary direct hit.
    std::shared_ptr<Piece> lookup(Permission const& held, lt::peer_request const& request, char* bytes)
    {
        std::lock_guard lock(gate_);
        if (!held || held != permission_) return {};
        if (preview_) preview_->before_demand(cache_, request.piece);
        auto piece = cache_.reserve(request.piece, held->metadata->piece_length());
        if (!piece->verified.empty())
            std::memcpy(bytes, piece->verified.data() + request.start, request.length);
        return piece;
    }

    // Reserve one of the existing upload permits, never an additional
    // buffer. A speculative refusal is not a rejected network request.
    std::shared_ptr<Preview const> preview(Permission const& held, Layout const& layout,
                                           std::vector<lt::peer_request> const& queue)
    {
        std::lock_guard lock(gate_);
        if (!held || held != permission_ || preview_ || pending_ >= ITO_LT_UPLOAD_JOBS - 2)
            return {};
        preview_ = Preview::reserve(cache_, held, layout, queue);
        if (preview_) ++pending_;
        return preview_;
    }

    void settle_preview(bool success)
    {
        std::lock_guard lock(gate_);
        preview_->settle(cache_, success && preview_->held == permission_);
        preview_.reset();
        --pending_;
    }

    void invalidate(lt::piece_index_t index)
    {
        std::lock_guard lock(gate_);
        cache_.invalidate(index);
    }

    bool current(std::shared_ptr<Piece> const& piece, Preview const* hint = nullptr) const
    {
        std::lock_guard lock(gate_);
        return (!hint || (hint == preview_.get() && !hint->cancelled)) && cache_.current(piece);
    }

    bool publish(Permission const& held, std::shared_ptr<Piece> const& piece,
                 std::vector<char> data, Preview const* hint,
                 std::unique_ptr<BlockProof> proof = {})
    {
        std::lock_guard lock(gate_);
        if (!held || held != permission_ || !cache_.current(piece)
            || (hint && (hint != preview_.get() || hint->cancelled))) return false;
        piece->verified = std::move(data);
        piece->proof = std::move(proof);
        return true;
    }

    void fault(lt::piece_index_t piece, Preview const* hint = nullptr)
    {
        std::lock_guard lock(gate_);
        // Shutdown revokes before cancelling the host wait. A false reply
        // from that retired preview cannot diagnose the underlying media.
        if (hint && (hint != preview_.get() || hint->held != permission_)) return;
        drop_grant();
        disconnect_ = true;
        if (suspect_ < 0) suspect_ = static_cast<int>(piece);
    }
};
}
