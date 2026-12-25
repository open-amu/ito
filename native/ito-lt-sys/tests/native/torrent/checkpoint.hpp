// Only a fresh paused picker can consume restart candidates. A raw caller
// cannot replace an old picker's have proof or alter the capture length.
#pragma once

#include "../length.hpp"
#include "candidate.hpp"
#include "recheck.hpp"

namespace contract::torrent {
inline void hold_a_checkpoint_for_the_next_build()
{
    Paused test(true);
    uint8_t held = 0;
    uint32_t count = 0;
    verify(ito_lt_torrent_capture(test.session, &held, 1, &count) == ITO_LT_OK
           && count == 1 && held == 1 && test.host.writes == 1, "missing restart candidate");
    auto const& disk = test.host.disk;
    std::cout << test.session << ' ' << count << ' ' << unsigned(held) << ' '
              << disk[0] << disk[1] << disk[2] << std::endl;
    std::cin.get();
    throw std::runtime_error("supervisor released the checkpoint owner");
}

inline void only_the_compatible_build_can_rehash_the_candidate()
{
    Candidate retained;
    verify(retained.read(), "invalid restart candidate");
    // Numeric handles are process-local. Load the same immutable metadata
    // into an empty picker and submit only the supervisor's retained bytes.
    Paused fresh(false);
    uint32_t ready = 0;
    verify(!fresh.have() && !fresh.host.writes
           && ito_lt_torrent_restart_ready(fresh.session, 0, &ready) == ITO_LT_OK && ready == 1
           && ito_lt_torrent_restart_piece(fresh.session, 0, retained.bytes.data(),
                                           contract::abi_length(retained.bytes.size())) == ITO_LT_OK,
           "fresh picker refused the retained candidate");
    auto const observed = fresh.wait();
    verify(observed.paused && !observed.ingest && !observed.payload_bytes && !observed.transferring
           && fresh.have() && fresh.host.reads == 1 && fresh.host.writes == 1 && !fresh.host.clears
           && ito_lt_torrent_close(fresh.session) == ITO_LT_OK, "restart omitted verification");
    std::cout << "verified" << std::endl;
}

inline void capture_requires_exact_disjoint_outputs_and_a_live_generation()
{
    Paused test(true);
    auto const session = test.session;
    uint32_t count = 57;
    uint8_t output[]{8, 9};
    auto capture = [&](uint8_t* out, uint32_t length) {
        return ito_lt_torrent_capture(session, out, length, &count);
    };
    verify(ito_lt_torrent_capture(session, output, 1, nullptr) == ITO_LT_INVALID
           && capture(reinterpret_cast<uint8_t*>(&count), 1) == ITO_LT_INVALID
           && capture(nullptr, 1) == ITO_LT_INVALID && capture(output, 0) == ITO_LT_INVALID
           && capture(output, 2) == ITO_LT_INVALID
           && capture(output, ITO_LT_MAX_PIECES + 1) == ITO_LT_INVALID
           && count == 57 && output[0] == 8 && output[1] == 9, "malformed capture wrote bytes");
    verify(capture(nullptr, 0) == ITO_LT_OK && count == 1, "missing piece count");
    count = 0;
    verify(capture(output, 1) == ITO_LT_OK && count == 1 && output[0] == 1 && output[1] == 9,
           "capture omitted or overran the held piece");
    count = 37;
    verify(ito_lt_torrent_reset(session) == ITO_LT_OK && capture(output, 1) == ITO_LT_BUSY
           && test.wait().checked && capture(nullptr, 0) == ITO_LT_BUSY
           && ito_lt_torrent_close(session) == ITO_LT_OK && capture(output, 1) == ITO_LT_STALE
           && count == 37 && output[0] == 1, "withdrawn picker yielded a checkpoint");
}

inline void restart_rehashes_each_candidate_once_and_never_reuses_old_ingress()
{
    for (bool damaged : {false, true}) {
        Paused test(false);
        auto const session = test.session;
        auto restart = [&] {
            return ito_lt_torrent_restart_piece(session, 0, test.bytes.data(), contract::abi_length(test.bytes.size()));
        };
        uint32_t ready = 22;
        verify(ito_lt_torrent_restart_ready(session, 0, nullptr) == ITO_LT_INVALID
               && ito_lt_torrent_restart_ready(session, 1, &ready) == ITO_LT_INVALID && ready == 22
               && ito_lt_torrent_restart_ready(session, 0, &ready) == ITO_LT_OK && ready == 1,
               "invalid preflight mutated its output");
        verify(ito_lt_torrent_restart_piece(session, 0, nullptr, 3) == ITO_LT_INVALID
               && ito_lt_torrent_restart_piece(session, 0, test.bytes.data(), 0) == ITO_LT_INVALID
               && ito_lt_torrent_restart_piece(session, 0, test.bytes.data(), ITO_LT_MAX_PIECE + 1)
                   == ITO_LT_INVALID
               && ito_lt_torrent_restart_piece(session, 0, test.bytes.data(), 2) == ITO_LT_INVALID
               && ito_lt_torrent_restart_piece(session, 1, test.bytes.data(), 3) == ITO_LT_INVALID
               && test.recheck() == ITO_LT_INVALID && !test.host.writes, "bad restart admitted");
        if (damaged) test.bytes[0] ^= 1;
        uint8_t held = 9;
        uint32_t count = 88;
        verify(restart() == ITO_LT_OK && restart() == ITO_LT_INVALID
               && ito_lt_torrent_pause(session, 0) == ITO_LT_BUSY
               && ito_lt_torrent_capture(session, &held, 1, &count) == ITO_LT_BUSY
               && held == 9 && count == 88, "submission visible before its hash");
        auto const observed = test.wait();
        verify(observed.paused && observed.ingest == (damaged ? 2u : 0u)
               && !observed.payload_bytes && !observed.transferring && test.have() != damaged
               && test.host.reads == 1 && test.host.writes == 1 && test.host.clears == unsigned(damaged)
               && ito_lt_torrent_capture(session, &held, 1, &count) == ITO_LT_OK
               && count == 1 && held == unsigned(!damaged) && restart() == ITO_LT_INVALID,
               "checkpoint replaced independent verification");
        verify(ito_lt_torrent_close(session) == ITO_LT_OK && restart() == ITO_LT_STALE
               && ito_lt_torrent_restart_ready(session, 0, &ready) == ITO_LT_STALE,
               "restart reused a retired generation");
    }
}

inline void resuming_reselecting_or_submitting_forecloses_restart_even_after_a_pause()
{
    for (int scenario : {0, 1, 2}) {
        Paused test(scenario == 2);
        if (scenario == 0)
            verify(ito_lt_torrent_pause(test.session, 0) == ITO_LT_OK && !test.wait().paused
                   && ito_lt_torrent_pause(test.session, 1) == ITO_LT_OK && test.wait().paused,
                   "failed to cross the resume boundary");
        if (scenario == 1) test.reset();
        verify(ito_lt_torrent_restart_piece(test.session, 0, test.bytes.data(), 3) == ITO_LT_INVALID
               && test.have() == (scenario == 2) && test.host.writes == unsigned(scenario == 2)
               && ito_lt_torrent_close(test.session) == ITO_LT_OK, "stale restart authorized");
    }
}
}
