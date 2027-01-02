// Control the upstream callback boundary without asking the owner to
// inspect. The fixture never retains a borrowed alert or native handle.
#pragma once

#include "../length.hpp"
#include "recheck.hpp"
#include "../../../cpp/torrent/registry.hpp"
#include <future>

namespace ito::native::torrent {
struct CollectionProbe {
    static void settle(uint64_t session)
    {
        using namespace std::chrono;
        auto const until = steady_clock::now() + seconds(5);
        contract::verify(torrents().call(session, [&](Owner& owner) {
            while (!owner.disk_.idle()) {
                if (steady_clock::now() >= until) return ITO_LT_FAILED;
                std::this_thread::yield();
            }
            return ITO_LT_OK;
        }) == ITO_LT_OK, "disk callback did not finish");
    }

    template<class Action>
    static void upstream(uint64_t session, Action action)
    {
        std::exception_ptr failure;
        contract::verify(torrents().call(session, [&](Owner& owner) {
            try { action(*owner.backend_); }
            catch (...) { failure = std::current_exception(); }
            return ITO_LT_OK;
        }) == ITO_LT_OK, "upstream session unavailable");
        if (failure) std::rethrow_exception(failure);
    }

    static void pause(uint64_t session)
    {
        contract::verify(torrents().call(session, [](Owner& owner) {
            return owner.motion_.request(owner.source_.handle(), true);
        }) == ITO_LT_OK, "pause injection failed");
    }

    static void upload_fault(uint64_t session)
    {
        contract::verify(torrents().call(session, [](Owner& owner) {
            owner.disk_.upload().fault(lt::piece_index_t{0});
            return ITO_LT_OK;
        }) == ITO_LT_OK, "upload fault injection failed");
    }

    // Model a send buffer that the peer keeps after its disk callback.
    // Release the registry slot between calls just as a real upload would.
    template<class Action>
    static void during_upload(uint64_t session, Action action)
    {
        disk::Upload::Permission held;
        contract::verify(torrents().call(session, [&](Owner& owner) {
            auto& upload = owner.disk_.upload();
            if (!upload.enable({owner.source_.share_metadata(), {true}})) return ITO_LT_FAILED;
            held = upload.acquire(lt::piece_index_t{0});
            return held ? ITO_LT_OK : ITO_LT_FAILED;
        }) == ITO_LT_OK, "upload permit unavailable");
        action();
        contract::verify(torrents().call(session, [&](Owner& owner) {
            auto& upload = owner.disk_.upload();
            if (!upload.valid(held) || upload.status().pending != 1) return ITO_LT_FAILED;
            upload.release();
            upload.revoke();
            return ITO_LT_OK;
        }) == ITO_LT_OK, "upload permit retired early");
    }
};
}

namespace contract::torrent {
using ito::native::torrent::CollectionProbe;

struct Collecting : Paused {
    Collecting() : Paused(true)
    {
        verify(!collect() && ito_lt_torrent_pause(session, 0) == ITO_LT_OK
               && !collect() && !wait().paused && wait().checked && collect(),
               "only a settled running inspect can authorize collection");
    }

    void close()
    {
        verify(ito_lt_torrent_close(session) == ITO_LT_OK, "collection shutdown");
    }

    bool collect() const
    {
        uint32_t current = 2;
        verify(ito_lt_torrent_collect(session, &current) == ITO_LT_OK && current <= 1,
               "invalid collection result");
        return current;
    }

    ito_lt_disk_stats stats() const
    {
        ito_lt_disk_stats result{};
        verify(ito_lt_torrent_disk_stats(session, &result) == ITO_LT_OK, "collection diagnostics");
        return result;
    }

    ito_lt_request take(uint32_t kind) const
    {
        uint64_t ticket = 0;
        ito_lt_request request{};
        auto scratch = transfer();
        verify(ito_lt_torrent_wait_disk(session, 0, 5000000, &ticket) == ITO_LT_OK && ticket
               && ito_lt_torrent_poll(session, &request, scratch.data(), contract::abi_length(scratch.size())) == ITO_LT_OK
               && request.ticket == ticket && request.kind == kind, "unexpected disk ticket");
        return request;
    }

    ito_lt_request request() const
    {
        verify(ito_lt_torrent_request_read(session, 1, 0, 0, 0, 0) == ITO_LT_OK, "hot read rejected");
        return take(ITO_LT_READ);
    }

    void finish(ito_lt_request held)
    {
        host.complete(session, held, {});
        CollectionProbe::settle(session);
    }
};

inline void collection_delivers_verified_bytes_without_an_inspection()
{
    Collecting test;
    auto const before = test.stats();
    auto const held = test.request();
    uint32_t length = 99;
    verify(test.collect() && ito_lt_torrent_poll_read(test.session, 1, nullptr, 0, &length) == ITO_LT_OK
           && !length, "in-flight read lost its authorization");
    test.finish(held);
    // With the reply queued, even a single synchronous metadata lookup
    // would now block delivery behind the network thread.
    std::promise<void> parked, release;
    auto started = parked.get_future();
    std::packaged_task<bool()> hold([ready = std::move(parked), done = release.get_future()]() mutable {
        ready.set_value();
        return done.wait_for(std::chrono::seconds(5)) == std::future_status::ready;
    });
    auto released = hold.get_future();
    CollectionProbe::upstream(test.session, [&](lt::session& backend) {
        lt::post(backend.get_context(), [task = std::move(hold)]() mutable { task(); });
    });
    verify(started.wait_for(std::chrono::seconds(5)) == std::future_status::ready, "network thread stalled");
    std::array<uint8_t, 3> output{};
    verify(test.collect()
           && ito_lt_torrent_poll_read(test.session, 1, output.data(), 3, &length) == ITO_LT_OK
           && length == 3 && output == test.bytes
           && ito_lt_torrent_poll_read(test.session, 1, nullptr, 0, &length) == ITO_LT_STALE,
           "collection did not deliver a single verified result");
    release.set_value();
    verify(released.get(), "hot delivery waited for the network thread");
    auto const after = test.stats();
    verify(after.inspections == before.inspections && after.collections == before.collections + 2
           && after.read_requests == 1 && after.v1_hashes == 1, "hot collection repeated work");
    test.close();
}

inline void cancelled_replies_hold_their_slot_until_a_fenced_drain()
{
    Collecting test;
    auto const session = test.session;
    test.stats();
    auto const held = test.request();
    verify(ito_lt_torrent_cancel_read(session, 1) == ITO_LT_OK && test.collect(),
           "cancellation changed playback authority");
    test.finish(held);
    verify(test.collect() && !test.stats().playback_drains
           && ito_lt_torrent_request_read(session, 2, 0, 0, 0, 0) == ITO_LT_BUSY,
           "unfenced pop released a cancelled slot");
    verify(test.wait().idle && test.stats().playback_drains == 1 && !test.stats().v1_hashes
           && ito_lt_torrent_request_read(session, 2, 0, 0, 0, 0) == ITO_LT_OK,
           "fence failed to release a cancelled slot exactly once");
    test.close();
}

inline void a_fence_retires_only_replied_reads_while_an_upload_is_pending()
{
    for (bool collect_first : {false, true}) {
        Collecting test;
        auto const session = test.session;
        test.stats();
        auto const held = test.request();
        verify(ito_lt_torrent_cancel_read(session, 1) == ITO_LT_OK, "cancel rejected");
        auto retry = [&] { return ito_lt_torrent_request_read(session, 2, 0, 0, 0, 0); };
        auto fence = [&] {
            ito_lt_snapshot view{};
            verify(ito_lt_torrent_inspect(session, &view, &test.slot, 1) == ITO_LT_OK
                   && view.checked && !view.idle, "fence ignored an outstanding upload");
        };
        fence();
        verify(!test.stats().playback_drains && retry() == ITO_LT_BUSY,
               "fence reused a slot with an outstanding read");
        test.finish(held);
        CollectionProbe::during_upload(session, [&] {
            if (collect_first)
                verify(test.collect() && !test.stats().playback_drains && retry() == ITO_LT_BUSY,
                       "collection retired a slot before the fence");
            fence();
            verify(test.stats().playback_drains == 1 && !test.stats().v1_hashes
                   && retry() == ITO_LT_OK, "unrelated upload blocked a replied slot");
        });
        test.close();
    }
}
}
