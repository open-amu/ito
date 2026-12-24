// A terminal reply retains only verified bytes. Its slot owns the
// reservation until a successful copy, a recheck result or cancellation.
#pragma once

#include "read_health.hpp"
#include "../disk/upload.hpp"
#include "ito_lt.h"
#include <algorithm>
#include <cstring>
#include <variant>

namespace ito::native::torrent {
class ReadReply {
    struct Failed {};
    struct Available { boost::shared_array<char> bytes; uint32_t size; };
    std::variant<Failed, Available> result_;

    ReadReply() = default;

public:
    static ReadReply failed() { return {}; }

    static ReadReply verify(lt::read_piece_alert const& reply, uint32_t length,
                            lt::torrent_info const& metadata, disk::ReadProof const& proof,
                            ReadHealth& health, disk::PlaybackStats* stats)
    {
        if (!health.verify(reply, length, metadata, proof, stats)) return failed();
        ReadReply verified;
        verified.result_ = Available{reply.buffer, static_cast<uint32_t>(reply.size)};
        return verified;
    }

    uint32_t poll(lt::piece_index_t piece, uint32_t logical, ReadHealth const& health,
                  disk::Upload const& upload, uint8_t* bytes, uint32_t capacity, uint32_t& length) const
    {
        auto const* ready = std::get_if<Available>(&result_);
        // An upload fault between the length probe and the copy can
        // revoke an already verified buffer. Recheck on both calls.
        if (!ready || health.suspect(piece) || upload.status().suspect == static_cast<int>(piece))
            return ITO_LT_PIECE_RECHECK_REQUIRED;
        if (bytes) {
            if (capacity != logical || capacity < ready->size) return ITO_LT_INVALID;
            std::memcpy(bytes, ready->bytes.get(), ready->size);
            // Only v2-only pieces can omit their synthetic padding.
            std::fill(bytes + ready->size, bytes + capacity, 0);
        }
        length = logical;
        return ITO_LT_OK;
    }
};
}
