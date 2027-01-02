// One three-byte test piece, one host buffer and a counted flush fence.
// Every call checks the raw ABI before publishing a result.
#pragma once

#include "../length.hpp"
#include "../session/check.hpp"
#include "ito_lt.h"
#include <algorithm>
#include <array>
#include <chrono>
#include <string>
#include <thread>
#include <vector>

namespace contract::torrent {
using Block = std::array<uint8_t, ITO_LT_BLOCK>;
using Transfer = std::vector<uint8_t>;

// A poll buffer holds exactly one merged request.
inline Transfer transfer() { return Transfer(ITO_LT_MAX_TRANSFER); }

inline uint64_t open_session(uint32_t limit)
{
    uint64_t current = 0;
    verify(ito_lt_torrent_open(limit, &current) == ITO_LT_OK && current, "open failed");
    return current;
}

// A single v1 piece containing the three bytes "abc". The host sends
// only the raw info dictionary, never the surrounding source credentials.
inline std::string metadata()
{
    return "d4:infod6:lengthi3e4:name1:x12:piece lengthi16384e"
           "6:pieces20:\xa9\x99\x3e\x36\x47\x06\x81\x6a\xba\x3e\x25\x71\x78\x50\xc2\x6c"
           "\x9c\xd0\xd8\x9d" "ee";
}

inline uint32_t load(uint64_t current, std::string const& content)
{
    return ito_lt_torrent_load(current, reinterpret_cast<uint8_t const*>(content.data()),
                               static_cast<uint32_t>(content.size()));
}

struct Host {
    Block disk{};
    unsigned writes = 0;
    unsigned reads = 0;
    unsigned clears = 0;
    unsigned flushes = 0;

    void complete(uint64_t current, ito_lt_request request, Transfer const& scratch)
    {
        bool const read = request.kind == ITO_LT_READ;
        verify(!request.offset && request.length == (request.kind == ITO_LT_FLUSH ? 0u : 3u),
               "wrong disk mapping");
        if (request.kind == ITO_LT_WRITE) {
            std::copy_n(scratch.begin(), disk.size(), disk.begin());
            ++writes;
        } else if (read) {
            verify(writes > clears, "read of unwritten data");
            ++reads;
        } else if (request.kind == ITO_LT_CLEAR) {
            disk.fill(0);
            ++clears;
        } else {
            verify(request.kind == ITO_LT_FLUSH, "unknown disk request");
            ++flushes;
        }
        auto const ticket = request.ticket;
        verify(ito_lt_torrent_complete(current, ticket, 1, disk.data(), 1) == ITO_LT_INVALID
               && ito_lt_torrent_complete(current, ticket, 1, read ? disk.data() : nullptr,
                                          read ? 3 : 0) == ITO_LT_OK
               && ito_lt_torrent_complete(current, ticket, 1, nullptr, 0) == ITO_LT_STALE,
               "malformed or replayed completion advanced the disk");
    }
};

inline ito_lt_snapshot inspect(uint64_t current, ito_lt_file& slot, Host* host = nullptr,
                               uint64_t payload = 3)
{
    auto scratch = transfer();
    ito_lt_request request{};
    verify(ito_lt_torrent_poll(current, &request, scratch.data(), contract::abi_length(scratch.size())) == ITO_LT_OK,
           "disk poll failed");
    // An all-disabled torrent can be considered finished on initial check.
    // Its flush is real work even before a user selection exists.
    if (request.ticket && host) host->complete(current, request, scratch);
    else if (request.ticket)
        verify(request.kind == ITO_LT_FLUSH
               && ito_lt_torrent_complete(current, request.ticket, 1, nullptr, 0) == ITO_LT_OK,
               "payload before authorization");
    ito_lt_snapshot snapshot{};
    verify(ito_lt_torrent_inspect(current, &snapshot, &slot, 1) == ITO_LT_OK
           && !snapshot.payload_bytes && !snapshot.transferring && snapshot.file_count == 1
           && snapshot.piece_length == ITO_LT_BLOCK && slot.bytes == payload && !slot.padding,
           "bad snapshot");
    return snapshot;
}
}
