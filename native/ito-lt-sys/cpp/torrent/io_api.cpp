// Playback and disk I/O borrow caller buffers only for the duration of
// a call. The disk waiter shares the exchange without taking the owner.
#include "entry.hpp"
#include "../disk/exchange.hpp"
#include "../session/outputs.hpp"

using namespace ito::native::torrent;
using ito::native::aligned;
using ito::native::disjoint;
using ito::native::sized_output;

extern "C" uint32_t ito_lt_torrent_have(uint64_t session, uint32_t piece, uint32_t* have) noexcept
{
    if (!aligned(have)) return ITO_LT_INVALID;
    return call(session, Entry::have, [&](Owner& current) { return current.have(piece, *have); });
}

extern "C" uint32_t ito_lt_torrent_collect(uint64_t session, uint32_t* current) noexcept
{
    if (!aligned(current)) return ITO_LT_INVALID;
    return call(session, Entry::collect, [&](Owner& owner) { return owner.collect(*current); });
}

extern "C" uint32_t ito_lt_torrent_request_read(uint64_t session, uint64_t request, uint32_t piece,
                                                uint32_t start, uint32_t length, uint32_t deadline_ms) noexcept
{
    if (!request || deadline_ms > INT32_MAX) return ITO_LT_INVALID;
    return call(session, Entry::request_read, [&](Owner& current) {
        return current.request_read(request, piece, start, length, deadline_ms);
    });
}

extern "C" uint32_t ito_lt_torrent_cancel_read(uint64_t session, uint64_t request) noexcept
{
    if (!request) return ITO_LT_INVALID;
    return call(session, Entry::cancel_read, [&](Owner& current) {
        return current.cancel_read(request);
    });
}

extern "C" uint32_t ito_lt_torrent_poll_read(uint64_t session, uint64_t request, uint8_t* bytes,
                                             uint32_t capacity, uint32_t* length) noexcept
{
    if (!request || !sized_output(length, bytes, capacity, ITO_LT_MAX_READ_BYTES)) return ITO_LT_INVALID;
    return call(session, Entry::poll_read, [&](Owner& current) {
        return current.poll_read(request, bytes, capacity, *length);
    });
}

extern "C" uint32_t ito_lt_torrent_poll(uint64_t session, ito_lt_request* request,
                                        uint8_t* data, uint32_t capacity) noexcept
{
    if (capacity != ITO_LT_MAX_TRANSFER || !disjoint(request, data, capacity)) return ITO_LT_INVALID;
    return call(session, Entry::poll, [&](Owner& current) { return current.poll(*request, data); });
}

extern "C" uint32_t ito_lt_torrent_complete(uint64_t session, uint64_t ticket, uint32_t success,
                                            uint8_t const* data, uint32_t length) noexcept
{
    if (success > 1 || length > ITO_LT_MAX_TRANSFER || (length && !data)) return ITO_LT_INVALID;
    return call(session, Entry::complete, [&](Owner& current) {
        return current.complete(ticket, success, data, length);
    });
}

// Never serialized with the session's operations, and never behind the
// failed-owner gate: poll reports a failure. Closing cancels the disk, which
// releases a blocked wait with STALE.
extern "C" uint32_t ito_lt_torrent_wait_disk(uint64_t session, uint64_t after, uint32_t timeout_us,
                                             uint64_t* ticket) noexcept
try {
    if (!ticket) return ITO_LT_INVALID;
    *ticket = 0;
    std::shared_ptr<ito::native::disk::Exchange> exchange;
    auto const status = torrents().share(session, [&](Owner const& current) { exchange = current.exchange(); });
    if (status != ITO_LT_OK) return status;
    return exchange->wait(after, std::chrono::microseconds{timeout_us}, *ticket);
} catch (...) {
    return ITO_LT_FAILED;
}

extern "C" uint32_t ito_lt_torrent_post_stats(uint64_t session) noexcept
{
    return call(session, Entry::post_stats, [](Owner& current) { return current.post(); });
}

extern "C" uint32_t ito_lt_torrent_disk_stats(uint64_t session, ito_lt_disk_stats* output) noexcept
{
    if (!aligned(output)) return ITO_LT_INVALID;
    return call(session, Entry::disk_stats, [&](Owner& current) {
        *output = current.disk_stats();
        return ITO_LT_OK;
    });
}
