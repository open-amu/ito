// A host waiter only learns tickets. It never delivers a request, sees each
// one once, and is released by cancellation rather than by its timeout.
#pragma once

#include "fixture.hpp"
#include "../../../cpp/disk/exchange.hpp"

namespace contract::disk {
inline void a_waiter_sees_each_request_once_and_cancellation_releases_it()
{
    using namespace std::chrono;
    Fixture f;
    auto const exchange = f.host.exchange();
    uint64_t ticket = 7;
    verify(exchange->wait(0, microseconds{0}, ticket) == ITO_LT_OK && !ticket,
           "idle disk reported a request");
    bool read = false;
    f.disk->async_read(f.storage, {last, 0, 9}, [&](auto buffer, auto const& error) {
        verify(!error && buffer, "waited read failed");
        read = true;
    });
    verify(exchange->wait(0, seconds{5}, ticket) == ITO_LT_OK && ticket,
           "published request was never reported");
    auto const seen = ticket;
    // A waiter that starts after publication still sees the request.
    verify(exchange->wait(0, microseconds{0}, ticket) == ITO_LT_OK && ticket == seen,
           "undelivered request was hidden from a new waiter");
    verify(exchange->wait(seen, microseconds{0}, ticket) == ITO_LT_OK && !ticket,
           "reported request was reported again");
    // Only poll delivers it.
    f.supply(2 * block, "last-nine");
    f.next();
    verify(read && exchange->wait(seen, microseconds{0}, ticket) == ITO_LT_OK && !ticket,
           "delivered request was reported");

    // Either order ends the same way: the wait reports STALE, long before
    // its timeout.
    uint32_t released = ITO_LT_OK;
    std::thread waiter([&] {
        uint64_t none = 0;
        released = exchange->wait(seen, minutes{1}, none);
    });
    f.host.cancel();
    waiter.join();
    verify(released == ITO_LT_STALE && exchange->wait(0, microseconds{0}, ticket) == ITO_LT_STALE,
           "cancellation left a waiter blocked");
}
}
