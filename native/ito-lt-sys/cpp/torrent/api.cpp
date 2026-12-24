// Reject invalid output ranges before reserving a live generation. No
// caller-owned buffer is retained by the session or its disk worker.
#include "registry.hpp"
#include "../disk/exchange.hpp"
#include "../session/outputs.hpp"

namespace {
using ito::native::aligned;
using ito::native::disjoint;
using ito::native::sized_output;
using ito::native::torrent::Owner;

using ito::native::torrent::torrents;

template <class Operation>
uint32_t call(uint64_t handle, Operation operation) noexcept
try {
    return torrents().call(handle, [&](Owner& current) { return current.call(operation); });
} catch (...) {
    return ITO_LT_FAILED;
}

uint32_t submit(Owner::Ingress ingress, uint64_t session, uint32_t piece,
                uint8_t const* data, uint32_t length) noexcept
{
    if (!data || !length || length > ITO_LT_MAX_PIECE) return ITO_LT_INVALID;
    return call(session, [&](Owner& current) { return current.piece(ingress, piece, data, length); });
}
}

extern "C" uint32_t ito_lt_torrent_open(uint32_t queue_limit, uint64_t* session) noexcept
try {
    if (!aligned(session) || !queue_limit || queue_limit > ITO_LT_MAX_QUEUE) return ITO_LT_INVALID;
    if (!ito_lt_library_version()) return ITO_LT_FAILED;
    return torrents().open(queue_limit, *session);
} catch (...) {
    return ITO_LT_FAILED;
}

extern "C" uint32_t ito_lt_torrent_close(uint64_t session) noexcept
try {
    return torrents().close(session);
} catch (...) {
    return ITO_LT_FAILED;
}

extern "C" uint32_t ito_lt_torrent_open_loopback(uint32_t queue_limit, uint32_t port,
                                                 uint64_t* session) noexcept
try {
    if (!aligned(session) || !queue_limit || queue_limit > ITO_LT_MAX_QUEUE
        || !port || port > UINT16_MAX) return ITO_LT_INVALID;
    if (!ito_lt_library_version()) return ITO_LT_FAILED;
    return torrents().open(queue_limit, *session, static_cast<uint16_t>(port));
} catch (...) {
    return ITO_LT_FAILED;
}

extern "C" uint32_t ito_lt_torrent_load_magnet(uint64_t session, uint8_t const* magnet,
                                               uint32_t length) noexcept
{
    if (!magnet || !length || length > ITO_LT_MAX_MAGNET) return ITO_LT_INVALID;
    return call(session, [&](Owner& current) { return current.magnet(magnet, length); });
}

extern "C" uint32_t ito_lt_torrent_start(uint64_t session) noexcept
{
    return call(session, [](Owner& current) { return current.start(); });
}

extern "C" uint32_t ito_lt_torrent_paused(uint64_t session, uint32_t* paused) noexcept
{
    if (!aligned(paused)) return ITO_LT_INVALID;
    return call(session, [&](Owner& current) { return current.paused(*paused); });
}

extern "C" uint32_t ito_lt_torrent_reset(uint64_t session) noexcept
{
    return call(session, [](Owner& current) { return current.reset(); });
}

extern "C" uint32_t ito_lt_torrent_recheck(uint64_t session, uint32_t piece,
                                          uint8_t const* data, uint32_t length) noexcept
{
    return submit(Owner::Ingress::retained, session, piece, data, length);
}

extern "C" uint32_t ito_lt_torrent_restart_ready(uint64_t session, uint32_t piece,
                                                 uint32_t* available) noexcept
{
    if (!aligned(available)) return ITO_LT_INVALID;
    return call(session, [&](Owner& current) { return current.restart_ready(piece, *available); });
}

extern "C" uint32_t ito_lt_torrent_restart_piece(uint64_t session, uint32_t piece,
                                                 uint8_t const* data, uint32_t length) noexcept
{
    return submit(Owner::Ingress::restart, session, piece, data, length);
}

extern "C" uint32_t ito_lt_torrent_capture(uint64_t session, uint8_t* candidates,
                                           uint32_t capacity, uint32_t* count) noexcept
{
    if (!sized_output(count, candidates, capacity, ITO_LT_MAX_PIECES)) return ITO_LT_INVALID;
    return call(session, [&](Owner& current) { return current.capture(candidates, capacity, *count); });
}

extern "C" uint32_t ito_lt_torrent_load(uint64_t session, uint8_t const* meta, uint32_t length) noexcept
{
    if (!meta || !length || length > ITO_LT_MAX_META) return ITO_LT_INVALID;
    return call(session, [&](Owner& current) { return current.load(meta, length); });
}

extern "C" uint32_t ito_lt_torrent_inspect(uint64_t session, ito_lt_snapshot* snapshot,
                                           ito_lt_file* files, uint32_t capacity) noexcept
{
    if (!capacity || capacity > ITO_LT_MAX_FILES || !disjoint(snapshot, files, capacity))
        return ITO_LT_INVALID;
    return call(session, [&](Owner& current) { return current.inspect(*snapshot, files, capacity); });
}

extern "C" uint32_t ito_lt_torrent_select(uint64_t session, uint8_t const* enabled,
                                          uint32_t count) noexcept
{
    if (!enabled || !count || count > ITO_LT_MAX_FILES) return ITO_LT_INVALID;
    return call(session, [&](Owner& current) { return current.select(enabled, count); });
}

extern "C" uint32_t ito_lt_torrent_pause(uint64_t session, uint32_t paused) noexcept
{
    if (paused > 1) return ITO_LT_INVALID;
    return call(session, [&](Owner& current) { return current.pause(paused != 0); });
}

extern "C" uint32_t ito_lt_torrent_piece(uint64_t session, uint32_t piece,
                                         uint8_t const* data, uint32_t length) noexcept
{
    return submit(Owner::Ingress::offline, session, piece, data, length);
}

extern "C" uint32_t ito_lt_torrent_have(uint64_t session, uint32_t piece, uint32_t* have) noexcept
{
    if (!aligned(have)) return ITO_LT_INVALID;
    return call(session, [&](Owner& current) { return current.have(piece, *have); });
}

extern "C" uint32_t ito_lt_torrent_request_read(uint64_t session, uint64_t request, uint32_t piece,
                                                uint32_t deadline_ms) noexcept
{
    if (!request || deadline_ms > INT32_MAX) return ITO_LT_INVALID;
    return call(session, [&](Owner& current) { return current.request_read(request, piece, deadline_ms); });
}

extern "C" uint32_t ito_lt_torrent_cancel_read(uint64_t session, uint64_t request) noexcept
{
    if (!request) return ITO_LT_INVALID;
    return call(session, [&](Owner& current) { return current.cancel_read(request); });
}

extern "C" uint32_t ito_lt_torrent_poll_read(uint64_t session, uint64_t request, uint8_t* bytes,
                                             uint32_t capacity, uint32_t* length) noexcept
{
    if (!request || !sized_output(length, bytes, capacity, ITO_LT_MAX_PIECE)) return ITO_LT_INVALID;
    return call(session, [&](Owner& current) {
        return current.poll_read(request, bytes, capacity, *length);
    });
}

extern "C" uint32_t ito_lt_torrent_poll(uint64_t session, ito_lt_request* request,
                                        uint8_t* data, uint32_t capacity) noexcept
{
    if (capacity != ITO_LT_MAX_TRANSFER || !disjoint(request, data, capacity)) return ITO_LT_INVALID;
    return call(session, [&](Owner& current) { return current.poll(*request, data); });
}

extern "C" uint32_t ito_lt_torrent_complete(uint64_t session, uint64_t ticket, uint32_t success,
                                            uint8_t const* data, uint32_t length) noexcept
{
    if (success > 1 || length > ITO_LT_MAX_TRANSFER || (length && !data)) return ITO_LT_INVALID;
    return call(session, [&](Owner& current) { return current.complete(ticket, success, data, length); });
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
    return call(session, [](Owner& current) { return current.post(); });
}

extern "C" uint32_t ito_lt_torrent_open_swarm(uint32_t queue_limit, uint16_t const* ports,
    uint32_t count, uint32_t download_limit, uint32_t upload_limit, uint32_t plaintext,
    uint64_t* session) noexcept
try {
    if (!queue_limit || queue_limit > ITO_LT_MAX_QUEUE || !count || count > ITO_LT_MAX_SEEDS
        || !disjoint(session, ports, count) || !download_limit || download_limit >= INT32_MAX
        || !upload_limit || upload_limit >= INT32_MAX || plaintext > 1) return ITO_LT_INVALID;
    std::vector<uint16_t> seeds(ports, ports + count);
    std::sort(seeds.begin(), seeds.end());
    if (!seeds.front() || std::adjacent_find(seeds.begin(), seeds.end()) != seeds.end())
        return ITO_LT_INVALID;
    if (!ito_lt_library_version()) return ITO_LT_FAILED;
    return torrents().open(queue_limit, *session, ito::native::torrent::PeerTransport(
        std::move(seeds), static_cast<int>(download_limit), static_cast<int>(upload_limit),
        plaintext ? ito::native::torrent::loopback::Mode::plaintext
                  : ito::native::torrent::loopback::Mode::encrypted));
} catch (...) {
    return ITO_LT_FAILED;
}

extern "C" uint32_t ito_lt_torrent_swarm(uint64_t session, ito_lt_swarm* observation) noexcept
{
    if (!aligned(observation)) return ITO_LT_INVALID;
    return call(session, [&](Owner& current) { return current.swarm(*observation); });
}

extern "C" uint32_t ito_lt_torrent_set_upload(uint64_t session, uint32_t enabled) noexcept
{
    if (enabled > 1) return ITO_LT_INVALID;
    return call(session, [&](Owner& current) { return current.set_upload(enabled != 0); });
}

extern "C" uint32_t ito_lt_torrent_disk_stats(uint64_t session, ito_lt_disk_stats* output) noexcept
{
    if (!aligned(output)) return ITO_LT_INVALID;
    return call(session, [&](Owner& current) {
        *output = current.disk_stats();
        return ITO_LT_OK;
    });
}
