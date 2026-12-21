// Synchronize on a deliberately in-flight operation. A closer must fence
// competing users immediately but leave the operation and its owner alive.
#pragma once

#include "../../../cpp/session/slots.hpp"
#include "check.hpp"
#include <chrono>
#include <functional>
#include <future>
#include <thread>

namespace contract {
static_assert(ito::native::next_generation(0) == 1);
static_assert(ito::native::next_generation((UINT64_MAX >> 3) - 1) == (UINT64_MAX >> 3));
static_assert(ito::native::next_generation(UINT64_MAX >> 3) == 0);

struct Resource {
    explicit Resource(uint32_t value) : label(value)
    {
        if (!label) throw std::runtime_error("constructor failure");
    }
    ~Resource()
    {
        if (join) join();
    }
    uint32_t label;
    std::function<void()> join;
};

inline void failed_operation()
{
    ito::native::Slots<Resource> slots;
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

inline void close_during_use()
{
    using namespace std::chrono;
    ito::native::Slots<Resource> slots;
    uint64_t handle{};
    verify(slots.open(42, handle) == ITO_LT_OK, "cannot reserve resource");
    std::promise<void> entered;
    std::promise<void> finish;
    auto resume = finish.get_future();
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
    auto closer = std::async(std::launch::async, [&] { return slots.close(handle); });
    auto const deadline = steady_clock::now() + seconds(10);
    uint32_t after = ITO_LT_BUSY;
    while (after == ITO_LT_BUSY && steady_clock::now() < deadline) {
        std::this_thread::yield();
        after = slots.call(handle, inspect);
    }
    // No other slot may be blocked by this operation or its closer.
    uint64_t other{};
    bool const independent = slots.open(9, other) == ITO_LT_OK
        && other != handle && slots.call(other, inspect) == ITO_LT_OK
        && slots.close(other) == ITO_LT_OK;
    bool const waiting = closer.wait_for(seconds(0)) == std::future_status::timeout;
    finish.set_value();
    auto const completed = operation.get();
    auto const closed = closer.get();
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

inline void close_during_join()
{
    std::promise<void> joining;
    std::promise<void> finish;
    auto resume = finish.get_future();
    ito::native::Slots<Resource> slots;
    std::array<uint64_t, ITO_LT_MAX_SESSIONS> handles{};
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
    auto const expired = slots.call(old, inspect);
    auto const available = slots.call(handles.back(), inspect);
    auto const full = slots.open(1, handles.front());
    finish.set_value();
    verify(close.get() == ITO_LT_OK && expired == ITO_LT_STALE && available == ITO_LT_OK,
           "join retained ownership or blocked another session");
    verify(full == ITO_LT_BUSY && handles.front() == old,
           "slot recycled before the retiring worker was joined");
    verify(slots.open(1, handles.front()) == ITO_LT_OK && handles.front() != old,
           "joined slot unavailable");
    for (auto handle : handles) verify(slots.close(handle) == ITO_LT_OK, "slot teardown");
}
}
