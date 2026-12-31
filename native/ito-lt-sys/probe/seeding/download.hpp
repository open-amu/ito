// The process holds eight independent writers until every playback and
// download is verified. Times use the supervisor's monotonic nanoseconds.
#pragma once

#include "ito_lt.h"
#include <array>
#include <cstdint>
#include <filesystem>
#include <functional>

namespace seeding {
struct Download {
    std::uint64_t end_ns = 0, bytes = 0;
    std::array<std::uint64_t, 4> wait_ns{};
    std::array<std::uint32_t, 4> pieces{};
};

struct Downloads {
    std::uint64_t start_ns = 0, end_ns = 0;
    std::array<Download, ITO_LT_MAX_SESSIONS> tasks{};
};

// Called once after each picker has the first deadline. The caller waits
// for all source queues to fill before releasing the common start.
Downloads download(std::filesystem::path const& root, std::uint16_t port,
                   std::function<std::uint64_t()> start);
}
