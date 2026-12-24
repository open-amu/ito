// A host waiter only learns tickets. It never delivers a request, sees each
// one once, and is released by cancellation rather than by its timeout.
#pragma once

#include "fixture.hpp"
#include <future>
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

inline void a_failed_consumer_retires_the_published_ticket_before_returning()
{
    using namespace std::chrono;
    ito::native::disk::Exchange exchange;
    std::promise<void> consuming;
    auto entered = consuming.get_future();
    std::promise<void> replied;
    auto reply = replied.get_future();
    char target = 0;
    auto work = std::async(std::launch::async, [&] {
        return exchange.read_ahead(7, 1, &target, [&] {
            consuming.set_value();
            reply.get();
            throw std::runtime_error("consumer failed");
        });
    });
    // Both the publication and the unlocked gate must precede consumption.
    entered.get();
    ito_lt_request request{};
    uint8_t byte = 42;
    bool upload = false;
    bool const completed = exchange.poll(request, &byte) == ITO_LT_OK
        && request.ticket && request.kind == ITO_LT_READ && request.offset == 7 && request.length == 1
        && exchange.complete(request.ticket, 1, &byte, 1, upload) == ITO_LT_OK;
    if (!completed) exchange.cancel();
    replied.set_value();
    verify(!work.get() && completed && !upload && target == 42, "failed consumer lost a reply");
    verify(exchange.complete(request.ticket, 1, &byte, 1, upload) == ITO_LT_STALE,
           "failed consumer left a live ticket");
    // Rejecting a duplicate reply alone cannot distinguish idle from
    // a ticket stuck in the succeeded phase.
    auto next = std::async(std::launch::async, [&] { return exchange.read(8, 1, &target); });
    uint64_t ticket = 0;
    byte = 17;
    bool const reused = exchange.wait(request.ticket, seconds{5}, ticket) == ITO_LT_OK
        && ticket > request.ticket && exchange.poll(request, &byte) == ITO_LT_OK
        && request.ticket == ticket && request.kind == ITO_LT_READ && request.offset == 8
        && exchange.complete(ticket, 1, &byte, 1, upload) == ITO_LT_OK;
    if (!reused) exchange.cancel();
    verify(next.get() && reused && target == 17, "failed consumer stranded the exchange");
}
}
