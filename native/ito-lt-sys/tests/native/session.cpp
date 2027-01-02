// Exercise the public C surface, including stale generations and complete
// output validation, before using the native worker fence in focused tests.
#include "length.hpp"
#include "ito_lt.h"
#include "session/alerts.hpp"
#include "session/discovery.hpp"
#include "session/slots.hpp"
#include <array>
#include <chrono>
#include <cstddef>
#include <iostream>
#include <thread>

namespace {
using contract::verify;

static_assert(sizeof(ito_lt_alert) == 24 && offsetof(ito_lt_alert, kind) == 16);
static_assert(sizeof(ito_lt_batch) == 16 && offsetof(ito_lt_batch, count) == 8);
static_assert(ITO_LT_MAX_SESSIONS == 8 && ITO_LT_MAX_REQUESTS == 64
              && ITO_LT_MAX_QUEUE == 1024 && ITO_LT_MAX_PAGE == 64);

void check_stale(uint64_t handle)
{
    ito_lt_alert record{42, 1, 2, 3};
    ito_lt_batch batch{5, 6, 7};
    verify(ito_lt_session_post_stats(handle) == ITO_LT_STALE
           && ito_lt_session_poll(handle, &record, 1, &batch) == ITO_LT_STALE
           && ito_lt_session_close(handle) == ITO_LT_STALE, "expired generation accepted");
    verify(record.sequence == 42 && batch.loss_epoch == 5 && batch.count == 6 && batch.more == 7,
           "stale poll modified caller memory");
}

void validate_outputs()
{
    uint64_t handle = 777;
    for (uint32_t limit : {0u, 1025u, UINT32_MAX})
        verify(ito_lt_session_open(limit, &handle) == ITO_LT_INVALID && handle == 777,
               "invalid queue accepted");
    verify(ito_lt_session_open(1, nullptr) == ITO_LT_INVALID, "missing handle accepted");
    verify(ito_lt_session_open(1, &handle) == ITO_LT_OK && handle, "minimum queue rejected");
    contract::discovery_contract(handle);
    std::array<ito_lt_alert, ITO_LT_MAX_PAGE> records{};
    ito_lt_batch batch{5, 6, 7};
    auto* const data = records.data();
    for (uint32_t capacity : {0u, 65u, UINT32_MAX})
        verify(ito_lt_session_poll(handle, data, capacity, &batch) == ITO_LT_INVALID,
               "invalid page accepted");
    verify(ito_lt_session_poll(handle, nullptr, 1, &batch) == ITO_LT_INVALID
           && ito_lt_session_poll(handle, data, 1, nullptr) == ITO_LT_INVALID,
           "missing output accepted");
    auto* const overlapping = reinterpret_cast<ito_lt_batch*>(data + 1);
    verify(ito_lt_session_poll(handle, data, 2, overlapping) == ITO_LT_INVALID,
           "overlapping outputs accepted");
    alignas(ito_lt_alert) unsigned char storage[sizeof(ito_lt_alert) + 1]{};
    auto* const unaligned = reinterpret_cast<ito_lt_alert*>(storage + 1);
    verify(ito_lt_session_poll(handle, unaligned, 1, &batch) == ITO_LT_INVALID,
           "unaligned alert accepted");
    verify(batch.loss_epoch == 5 && batch.count == 6 && batch.more == 7,
           "invalid poll wrote a batch");
    for (auto const& record : records)
        verify(!record.sequence && !record.payload_bytes && !record.kind && !record.reserved,
               "invalid poll wrote an alert");
    verify(ito_lt_session_poll(handle, data, contract::abi_length(records.size()), &batch) == ITO_LT_OK
           && !batch.loss_epoch && !batch.count && !batch.more, "expected empty first poll");
    verify(ito_lt_session_close(handle) == ITO_LT_OK, "empty close failed");
}

void reuse()
{
    check_stale(0);
    check_stale(UINT64_MAX);
    std::array<uint64_t, ITO_LT_MAX_SESSIONS> handles{};
    for (auto& handle : handles)
        verify(ito_lt_session_open(1024, &handle) == ITO_LT_OK && handle, "early slot limit");
    uint64_t extra = 777;
    verify(ito_lt_session_open(1, &extra) == ITO_LT_BUSY && extra == 777,
           "session slot budget exceeded");
    auto const stale = handles.front();
    verify(ito_lt_session_close(stale) == ITO_LT_OK, "close failed");
    check_stale(stale);
    verify(ito_lt_session_open(1024, &handles.front()) == ITO_LT_OK && handles.front() != stale,
           "session generation recycled");
    check_stale(stale);
    for (auto handle : handles) {
        verify(ito_lt_session_post_stats(handle) == ITO_LT_OK, "stale key disturbed owner");
        verify(ito_lt_session_close(handle) == ITO_LT_OK, "close with outstanding work failed");
    }
}

void request_limit()
{
    using namespace std::chrono;
    uint64_t handle{};
    verify(ito_lt_session_open(1024, &handle) == ITO_LT_OK, "open for request test");
    for (unsigned i = 0; i < ITO_LT_MAX_REQUESTS; ++i)
        verify(ito_lt_session_post_stats(handle) == ITO_LT_OK, "early request limit");
    verify(ito_lt_session_post_stats(handle) == ITO_LT_BUSY, "too many outstanding requests");
    std::array<ito_lt_alert, ITO_LT_MAX_PAGE> records{};
    ito_lt_batch batch{};
    uint64_t seen = 0;
    auto const deadline = steady_clock::now() + seconds(10);
    while (seen < ITO_LT_MAX_REQUESTS + 1) {
        verify(steady_clock::now() < deadline, "stats deadline");
        uint32_t const limit = seen == 0 ? 1u : static_cast<uint32_t>(ITO_LT_MAX_PAGE);
        verify(ito_lt_session_poll(handle, records.data(), limit, &batch) == ITO_LT_OK
               && !batch.loss_epoch && batch.count <= limit && batch.more <= 1,
               "invalid C stats page");
        for (uint32_t i = 0; i < batch.count; ++i) {
            auto const& record = records[i];
            verify(record.kind == ITO_LT_STATS && record.sequence == ++seen
                   && !record.payload_bytes && !record.reserved, "invalid C stats notice");
            if (seen == 1)
                verify(ito_lt_session_post_stats(handle) == ITO_LT_OK
                       && ito_lt_session_post_stats(handle) == ITO_LT_BUSY,
                       "poll failed to free exactly one request");
        }
        if (!batch.count) std::this_thread::yield();
    }
    verify(seen == ITO_LT_MAX_REQUESTS + 1 && !batch.more, "incorrect final page");
    verify(ito_lt_session_close(handle) == ITO_LT_OK, "close after drain failed");
    check_stale(handle);
}
}

int main()
try {
    verify(ito_lt_abi_version() == ITO_LT_ABI_VERSION && ito_lt_library_version() == 20016,
           "native handshake");
    validate_outputs();
    reuse();
    request_limit();
    contract::offline_policy();
    contract::closed_start_rejects_drift();
    contract::owned_pages();
    contract::lost_alerts();
    contract::reopening_reserves_every_role();
    contract::downloads_cannot_use_the_seeding_slot();
    contract::failed_operation();
    contract::close_during_use<ito::native::SessionKind::stats>();
    contract::close_during_use<ito::native::SessionKind::seeding>();
    contract::close_during_join<ito::native::SessionKind::stats>();
    contract::close_during_join<ito::native::SessionKind::seeding>();
    contract::racing_closers();
    return 0;
} catch (std::exception const& error) {
    std::cerr << error.what() << '\n';
    return 1;
}
