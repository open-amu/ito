// A reset is a negative proof. Only a successful new hash readback may
// return a previously held piece to the picker.
#pragma once

#include "../length.hpp"
#include "fixture.hpp"

namespace contract::torrent {
struct Paused {
    uint64_t session = open_session(64);
    Host host;
    ito_lt_file slot{};
    std::array<uint8_t, 3> bytes{'a', 'b', 'c'};
    uint8_t enabled = 1;

    ito_lt_snapshot wait()
    {
        using namespace std::chrono;
        auto const deadline = steady_clock::now() + seconds(5);
        for (;;) {
            auto const view = inspect(session, slot, &host);
            if (view.idle) return view;
            verify(steady_clock::now() < deadline, "recheck did not settle");
            std::this_thread::yield();
        }
    }

    bool have()
    {
        uint32_t held = 7;
        verify(ito_lt_torrent_have(session, 0, &held) == ITO_LT_OK && held <= 1,
               "invalid piece evidence");
        return held;
    }

    explicit Paused(bool with_data)
    {
        verify(load(session, metadata()) == ITO_LT_OK && wait().checked
               && ito_lt_torrent_select(session, &enabled, 1) == ITO_LT_OK && wait().priorities == 2
               && ito_lt_torrent_reset(session) == ITO_LT_BUSY,
               "running torrent reset");
        if (with_data)
            verify(ito_lt_torrent_piece(session, 0, bytes.data(), contract::abi_length(bytes.size())) == ITO_LT_OK
                   && !wait().ingest && have(), "failed to seed picker");
        verify(ito_lt_torrent_pause(session, 1) == ITO_LT_OK && wait().paused,
               "reset did not start paused");
    }

    void reset()
    {
        uint32_t held = 6;
        auto const flushes = host.flushes;
        verify(ito_lt_torrent_reset(session) == ITO_LT_OK
               && ito_lt_torrent_have(session, 0, &held) == ITO_LT_BUSY && held == 6,
               "old evidence survived reset");
        auto const view = wait();
        verify(view.paused && !view.priorities && !have() && host.flushes > flushes,
               "picker was not withdrawn or reset did not flush");
        verify(ito_lt_torrent_select(session, &enabled, 1) == ITO_LT_OK
               && wait().priorities == 2, "new selection not independently observed");
    }

    uint32_t recheck()
    {
        return ito_lt_torrent_recheck(session, 0, bytes.data(), contract::abi_length(bytes.size()));
    }
};

inline void reset_withdraws_old_have_and_rechecks_at_most_one_copy()
{
    for (bool damaged : {false, true}) {
        Paused test(true);
        auto const s = test.session;
        verify(test.recheck() == ITO_LT_INVALID && test.have(), "no reset before recheck");
        test.reset();
        verify(ito_lt_torrent_recheck(s, 0, nullptr, 3) == ITO_LT_INVALID
               && ito_lt_torrent_recheck(s, 0, test.bytes.data(), 0) == ITO_LT_INVALID
               && ito_lt_torrent_recheck(s, 0, test.bytes.data(), ITO_LT_MAX_PIECE + 1) == ITO_LT_INVALID
               && ito_lt_torrent_recheck(s, 0, test.bytes.data(), 2) == ITO_LT_INVALID
               && ito_lt_torrent_recheck(s, 1, test.bytes.data(), 3) == ITO_LT_INVALID,
               "malformed recheck mutated the picker");
        if (damaged) test.bytes[1] ^= 1;
        verify(test.recheck() == ITO_LT_OK && ito_lt_torrent_pause(s, 0) == ITO_LT_BUSY,
               "resume overtook verification");
        auto const view = test.wait();
        verify(view.paused && view.ingest == (damaged ? 2u : 0u) && test.have() != damaged
               && test.host.reads == 2 && test.host.writes == 2 && test.host.clears == unsigned(damaged)
               && test.recheck() == ITO_LT_INVALID, "stale proof authorized recheck");
        verify(ito_lt_torrent_close(s) == ITO_LT_OK && test.recheck() == ITO_LT_STALE
               && ito_lt_torrent_reset(s) == ITO_LT_STALE, "stale recheck accepted");
    }
}

inline void an_empty_picker_cannot_become_a_recheck_source()
{
    for (bool held : {false, true}) {
        Paused test(held);
        test.reset();
        if (held)
            verify(ito_lt_torrent_pause(test.session, 0) == ITO_LT_OK && !test.wait().paused,
                   "resume did not revoke unused rechecks");
        verify(test.recheck() == ITO_LT_INVALID && !test.have() && test.host.writes == unsigned(held)
               && ito_lt_torrent_close(test.session) == ITO_LT_OK,
               "invented or expired recheck source");
    }
}
}
