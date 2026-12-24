// Measure completed reads of an already verified piece, independently of
// peer timers, the OS file cache, and the cost of bringing the piece in.
#pragma once

#include "scenario.hpp"
#include "disk/upload.hpp"
#include <chrono>
#include <cstring>
#include <iostream>

namespace contention {
inline void measure_hits()
{
    using Clock = std::chrono::steady_clock;
    constexpr int width = 1 << 20;
    constexpr int requests = 4096;
    Payload const data(width);
    Fixture f(data.files);
    verify(f.host.upload().enable({data.metadata, {true, false}}), "missing upload grant");

    auto submit = [&](int i) {
        int const offset = (i % data.blocks) * block;
        f.disk->async_read(f.storage, {lt::piece_index_t{0}, offset, block},
            [&, offset](auto buffer, auto error) {
                verify(!error && buffer && buffer.size() == block
                       && std::memcmp(buffer.data(), data.bytes.data() + offset, block) == 0,
                       "incorrect verified slice");
            }, lt::disk_interface::force_copy);
    };
    submit(0);
    data.reply(f, f.take(ITO_LT_UPLOAD_READ, 0, width), 0, width);
    f.next();
    verify(f.host.idle(), "upload prime still active");

    // At most one network callback is retired per replacement. Vary the
    // order to avoid giving the first window every cold scheduler start.
    std::cout << "trial,window,blocks,worker_jobs,elapsed_ns\n";
    constexpr int windows[] = {1, 2, ITO_LT_UPLOAD_JOBS};
    for (int trial = 0; trial <= 6; ++trial) {
        for (int index = 0; index < 3; ++index) {
            int const window = windows[(index + trial) % 3];
            auto const before = f.host.statistics();
            auto const start = Clock::now();
            for (int i = 0; i < requests; ++i) {
                if (i >= window) f.next();
                submit(i);
            }
            for (int i = 0; i < window; ++i) f.next();
            auto const time = std::chrono::duration_cast<std::chrono::nanoseconds>(Clock::now() - start);
            auto const after = f.host.statistics();
            f.empty();
            verify(f.host.idle() && !f.host.failed() && !after.queued && !f.network.poll_one()
                   && after.upload_hits == before.upload_hits + requests
                   && after.upload_misses == before.upload_misses
                   && after.upload_bytes == before.upload_bytes
                   && after.jobs >= before.jobs && after.jobs - before.jobs <= requests
                   && time.count() > 0, "inconsistent cache hit accounting");
            if (trial) std::cout << trial << ',' << window << ',' << requests << ','
                                 << after.jobs - before.jobs << ',' << time.count() << '\n';
        }
    }
    verify(f.host.upload().revoke() && bool(std::cout), "upload diagnostic did not close");
}
}
