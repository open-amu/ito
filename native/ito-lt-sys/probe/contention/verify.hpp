// Isolate the production disk worker from peer quotas and filesystem costs.
// Each piece still crosses the host exchange once per transfer.
#pragma once

#include "scenario.hpp"
#include <algorithm>
#include <array>
#include <chrono>
#include <iomanip>
#include <iostream>
#include <numeric>
#include <vector>

namespace contention {
namespace verification {
struct Format {
    char const* name;
    bool v1;
    bool v2;
};

inline void report(Format format, int width, std::vector<double>& samples, ito_lt_disk_stats stats)
{
    auto const count = samples.size();
    auto const bytes = uint64_t(count) * width;
    verify(!stats.queued && stats.jobs == count && !stats.write_bytes && !stats.upload_bytes
           && stats.read_requests == bytes / ITO_LT_MAX_TRANSFER && stats.read_bytes == bytes,
           "incorrect verification work");
    auto const mean = std::accumulate(samples.begin(), samples.end(), 0.0) / count;
    std::sort(samples.begin(), samples.end());
    std::cout << std::fixed << std::setprecision(3)
              << "{\"diagnostic_only\":true,\"format\":\"" << format.name
              << "\",\"piece_bytes\":" << width << ",\"iterations\":" << count
              << ",\"mean_piece_us\":" << mean << ",\"p95_piece_us\":";
    // A one-iteration contract checks the entire path without claiming a tail.
    if (count >= 100) std::cout << samples[(95 * count - 1) / 100];
    else std::cout << "null";
    std::cout << ",\"read_requests\":" << stats.read_requests
              << ",\"read_bytes\":" << stats.read_bytes << "}\n";
    verify(bool(std::cout), "failed to write verification samples");
}

inline void measure(Payload const& data, Format format, int iterations)
{
    using Clock = std::chrono::steady_clock;
    auto const flags = format.v1 ? lt::disk_interface::v1_hash : lt::disk_job_flags_t{};
    std::array<lt::sha1_hash, 2> expected{};
    if (format.v1) {
        for (int i = 0; i < 2; ++i)
            expected[i] = data.metadata->hash_for_piece(lt::piece_index_t{i});
    }
    std::vector<lt::sha256_hash> leaves(format.v2 ? data.blocks : 0);
    std::vector<lt::sha256_hash> reference(2 * leaves.size());
    for (size_t i = 0; i < reference.size(); ++i)
        reference[i] = lt::hasher256(data.bytes.data() + i * block, block).final();

    // Keep the output span alive until the worker has stopped, even on timeout.
    struct {
        bool received = false;
        lt::piece_index_t piece{};
        lt::sha1_hash digest;
    } result;
    auto const completed = [&result](lt::piece_index_t piece, lt::sha1_hash const& digest,
                                     lt::storage_error const& error) {
        verify(!error && !result.received, "failed or duplicate verification callback");
        result.received = true;
        result.piece = piece;
        result.digest = digest;
    };
    Fixture f(data.files);
    auto const sample = [&](int index) {
        auto const piece = lt::piece_index_t{index};
        result.received = false;
        auto const start = Clock::now();
        f.disk->async_hash(f.storage, piece, leaves, flags, completed);
        for (int at = 0; at < data.size; at += data.fill) {
            auto const offset = uint64_t(index) * data.size + at;
            auto const ticket = f.take(ITO_LT_READ, offset, data.fill);
            data.reply(f, ticket, offset, data.fill);
        }
        f.next();
        auto const elapsed = Clock::now() - start;
        verify(result.received && result.piece == piece && result.digest == expected[index],
               "wrong piece or v1 digest");
        if (format.v2)
            verify(std::equal(leaves.begin(), leaves.end(), reference.begin() + index * data.blocks),
                   "wrong v2 leaf");
        verify(f.host.idle() && !f.host.failed() && !f.network.poll_one(), "unfinished verification");
        return std::chrono::duration<double, std::micro>(elapsed).count();
    };

    // Warm both offsets before enabling statistics. Alternating pieces makes
    // a stale output observable even in the single-iteration contract.
    std::vector<double> samples(iterations);
    sample(0);
    sample(1);
    verify(!f.host.statistics().jobs, "warmup counted as verification");
    for (int i = 0; i < iterations; ++i) samples[i] = sample(i % 2);
    f.empty();
    report(format, data.size, samples, f.host.statistics());
}
}

inline void verify_pieces(int iterations)
{
    verify(iterations > 0 && iterations <= 10000, "invalid verification iteration count");
    constexpr verification::Format formats[] = {
        {"v1", true, false}, {"v2", false, true}, {"hybrid", true, true}
    };
    for (int width : {1 << 20, 4 << 20}) {
        Payload const data(width);
        for (auto format : formats) verification::measure(data, format, iterations);
    }
}
}
