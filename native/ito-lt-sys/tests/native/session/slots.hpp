// Synchronize on a deliberately in-flight operation. A closer must fence
// competing users immediately but leave the operation and its owner alive.
#pragma once

#include "../../../cpp/session/slots.hpp"
#include "check.hpp"
#include <chrono>
#include <functional>
#include <future>
#include <memory>
#include <thread>

namespace contract {
using ito::native::SessionKind;
using ito::native::Slots;

constexpr bool exhausts_without_wrap(SessionKind kind)
{
    auto const first = next_generation(kind, 0);
    auto const step = next_generation(kind, first) - first;
    if (!first || step < 4) return false;
    auto const limit = UINT64_MAX >> ito::native::slot_bits;
    auto const last = first + (limit - first) / step * step;
    return next_generation(kind, last - step) == last && !next_generation(kind, last);
}

static_assert(ito::native::slot_bits == 3);
static_assert(exhausts_without_wrap(SessionKind::stats));
static_assert(exhausts_without_wrap(SessionKind::torrent));
static_assert(exhausts_without_wrap(SessionKind::discovery));
static_assert(exhausts_without_wrap(SessionKind::seeding));

struct Resource {
    explicit Resource(uint32_t value, std::shared_ptr<std::promise<void>> stop = {})
        : label(value), cancel(std::move(stop))
    {
        if (!label) throw std::runtime_error("constructor failure");
    }
    ~Resource()
    {
        if (join) join();
    }
    uint32_t label;
    std::shared_ptr<std::promise<void>> const cancel;
    std::function<void()> join;
};

// Each of the four tables needs its own generation even when all pick
// index zero. Reusing a slot must leave room for the other three roles.
inline void reopening_reserves_every_role()
{
    Slots<Resource> stats;
    uint64_t previous{};
    uint64_t current{};
    verify(stats.open(1, previous) == ITO_LT_OK && stats.close(previous) == ITO_LT_OK
           && stats.open(2, current) == ITO_LT_OK, "cannot reuse a session slot");
    auto const before = previous >> ito::native::slot_bits;
    auto const after = current >> ito::native::slot_bits;
    verify(after >= before + 4, "stats reused a generation reserved for the fourth role");
    verify(stats.close(previous) == ITO_LT_STALE && stats.close(current) == ITO_LT_OK,
           "late close disturbed the replacement");
}

template <class Table>
bool rejected(Table& table, uint64_t handle)
{
    bool touched = false;
    auto const call = table.call(handle, [&](Resource&) {
        touched = true;
        return ITO_LT_OK;
    });
    auto const share = table.share(handle, [&](Resource const&) { touched = true; });
    return call == ITO_LT_STALE && share == ITO_LT_STALE
        && table.close(handle) == ITO_LT_STALE && !touched;
}

inline void downloads_cannot_use_the_seeding_slot()
{
    Slots<Resource, SessionKind::torrent> torrents;
    Slots<Resource, SessionKind::stats> stats;
    Slots<Resource, SessionKind::discovery> discovery;
    Slots<Resource, SessionKind::seeding> seeds;
    std::array<uint64_t, ITO_LT_MAX_SESSIONS> downloads{}, offline{}, workers{};
    auto fill = [](auto& table, auto& handles) {
        for (auto& handle : handles)
            verify(table.open(1, handle) == ITO_LT_OK && handle, "early role limit");
        uint64_t extra = 777;
        verify(table.open(1, extra) == ITO_LT_BUSY && extra == 777, "role limit exceeded");
    };
    fill(torrents, downloads);
    fill(stats, offline);
    fill(discovery, workers);
    uint64_t seed = 777;
    verify(seeds.open(0, seed) == ITO_LT_FAILED && seed == 777,
           "failed seed constructor published a handle");
    for (int round = 0; round < 2; ++round) {
        auto const previous = seed;
        uint64_t extra = 777;
        verify(seeds.open(42, seed) == ITO_LT_OK && seed
               && seeds.open(1, extra) == ITO_LT_BUSY && extra == 777, "wrong seeding capacity");
        if (round) verify(rejected(seeds, previous), "expired seed disturbed replacement");
        for (std::size_t i = 0; i < downloads.size(); ++i) {
            verify(rejected(seeds, downloads[i]) && rejected(seeds, offline[i])
                   && rejected(seeds, workers[i]), "other role acquired a seed");
            if (i) verify(rejected(seeds, seed | i), "out-of-range index aliased a seed");
        }
        verify(rejected(torrents, seed) && rejected(stats, seed) && rejected(discovery, seed),
               "seed handle acquired another role");
        verify(torrents.open(1, extra) == ITO_LT_BUSY && extra == 777,
               "a live seed expanded download capacity");
        verify(seeds.close(seed) == ITO_LT_OK && rejected(seeds, seed), "seed close replayed");
    }
    for (std::size_t i = 0; i < downloads.size(); ++i)
        verify(torrents.close(downloads[i]) == ITO_LT_OK && stats.close(offline[i]) == ITO_LT_OK
               && discovery.close(workers[i]) == ITO_LT_OK, "seed disturbed another owner");
}

inline void failed_operation()
{
    Slots<Resource> slots;
    uint64_t handle = 777;
    for (unsigned i = 0; i < ITO_LT_MAX_SESSIONS; ++i)
        verify(slots.open(0, handle) == ITO_LT_FAILED && handle == 777,
               "failed open published a key");
    verify(slots.open(1, handle) == ITO_LT_OK, "reservation leaked");
    auto const result = slots.call(handle, [](Resource&) -> uint32_t {
        throw std::runtime_error("operation failure");
    });
    verify(result == ITO_LT_FAILED && slots.close(handle) == ITO_LT_OK,
           "exception stranded a slot");
}

template <SessionKind Kind>
void close_during_use()
{
    using namespace std::chrono;
    Slots<Resource, Kind> slots;
    auto finish = std::make_shared<std::promise<void>>();
    uint64_t handle{};
    verify(slots.open(42, handle, finish) == ITO_LT_OK, "cannot reserve resource");
    std::promise<void> entered;
    auto resume = finish->get_future();
    auto operation = std::async(std::launch::async, [&] {
        return slots.call(handle, [&](Resource& owner) {
            entered.set_value();
            resume.wait();
            return owner.label == 42 ? ITO_LT_OK : ITO_LT_FAILED;
        });
    });
    entered.get_future().wait();
    auto inspect = [](Resource&) { return ITO_LT_OK; };
    auto const competing = slots.call(handle, inspect);
    std::shared_ptr<std::promise<void>> cancel;
    auto const shared = slots.share(handle, [&](Resource const& owner) { cancel = owner.cancel; });
    auto closer = std::async(std::launch::async, [&] { return slots.close(handle); });
    auto const deadline = steady_clock::now() + seconds(10);
    uint32_t after = ITO_LT_BUSY;
    while (after == ITO_LT_BUSY && steady_clock::now() < deadline) {
        std::this_thread::yield();
        after = slots.call(handle, inspect);
    }
    auto const revoked = slots.share(handle, [](Resource const&) {});
    uint64_t other = 777;
    bool const independent = Kind == SessionKind::seeding
        ? slots.open(9, other) == ITO_LT_BUSY && other == 777
        : slots.open(9, other) == ITO_LT_OK && other != handle
            && slots.call(other, inspect) == ITO_LT_OK && slots.close(other) == ITO_LT_OK;
    bool const waiting = closer.wait_for(seconds(0)) == std::future_status::timeout;
    (cancel ? cancel : finish)->set_value();
    auto const completed = operation.get();
    auto const closed = closer.get();
    verify(shared == ITO_LT_OK && cancel == finish && revoked == ITO_LT_STALE,
           "cancellation was lost or shared after revocation");
    verify(competing == ITO_LT_BUSY && after == ITO_LT_STALE && independent && waiting,
           "close failed to fence exactly one slot");
    verify(completed == ITO_LT_OK && closed == ITO_LT_OK && slots.close(handle) == ITO_LT_STALE,
           "close failed to wait for its owner");
}

inline void racing_closers()
{
    uint64_t handle{};
    verify(ito_lt_session_open(16, &handle) == ITO_LT_OK, "cannot open racing session");
    verify(ito_lt_session_post_stats(handle) == ITO_LT_OK, "cannot queue before close");
    std::promise<void> start;
    auto ready = start.get_future().share();
    auto close = [=] {
        ready.wait();
        return ito_lt_session_close(handle);
    };
    auto first = std::async(std::launch::async, close);
    auto second = std::async(std::launch::async, close);
    start.set_value();
    auto const left = first.get();
    auto const right = second.get();
    verify((left == ITO_LT_OK && right == ITO_LT_STALE)
           || (left == ITO_LT_STALE && right == ITO_LT_OK), "concurrent close leaked ownership");
}

template <SessionKind Kind>
void close_during_join()
{
    std::promise<void> joining;
    std::promise<void> finish;
    auto resume = finish.get_future();
    Slots<Resource, Kind> slots;
    std::array<uint64_t, Kind == SessionKind::seeding ? 1 : ITO_LT_MAX_SESSIONS> handles{};
    for (auto& handle : handles)
        verify(slots.open(1, handle) == ITO_LT_OK, "slot setup");
    auto const old = handles.front();
    verify(slots.call(old, [&](Resource& owner) {
        owner.join = [&] {
            joining.set_value();
            resume.wait();
        };
        return ITO_LT_OK;
    }) == ITO_LT_OK, "cannot attach join fence");
    auto close = std::async(std::launch::async, [&] { return slots.close(old); });
    joining.get_future().wait();
    auto inspect = [](Resource&) { return ITO_LT_OK; };
    bool const expired = rejected(slots, old);
    bool const available = handles.size() == 1 || slots.call(handles.back(), inspect) == ITO_LT_OK;
    auto const full = slots.open(1, handles.front());
    finish.set_value();
    verify(close.get() == ITO_LT_OK && expired && available,
           "join retained ownership or blocked another session");
    verify(full == ITO_LT_BUSY && handles.front() == old,
           "slot recycled before the retiring worker was joined");
    verify(slots.open(1, handles.front()) == ITO_LT_OK && handles.front() != old
           && rejected(slots, old),
           "joined slot unavailable");
    for (auto handle : handles) verify(slots.close(handle) == ITO_LT_OK, "slot teardown");
}
}
