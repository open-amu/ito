// The supervisor owns the only copy of the killed picker's checkpoint and
// three host bytes. Its old handle is evidence for a stale-call check only.
#pragma once

#include <array>
#include <cstdint>
#include <iostream>

namespace contract::torrent {
struct Candidate {
    uint64_t previous = 0;
    std::array<uint8_t, 3> bytes{};

    bool read()
    {
        unsigned count = 0;
        unsigned held = 0;
        return std::cin >> previous >> count >> held >> bytes[0] >> bytes[1] >> bytes[2]
            && previous && count == 1 && held == 1;
    }
};
}
