// Session control accepts borrowed inputs only for the duration of a call.
#include "entry.hpp"
#include "policy.hpp"
#include "../session/outputs.hpp"
#include <algorithm>
#include <vector>

namespace {
using ito::native::aligned;
using ito::native::disjoint;
using ito::native::sized_output;
using ito::native::torrent::Entry;
using ito::native::torrent::Owner;
using ito::native::torrent::Transport;
using ito::native::torrent::call;
using ito::native::torrent::torrents;

uint32_t submit(Owner::Ingress ingress, uint64_t session, uint32_t piece,
                uint8_t const* data, uint32_t length) noexcept
{
    return call(session, Entry::piece, [&](Owner& current) {
        return current.piece(ingress, piece, data, length);
    }, data && length && length <= ITO_LT_MAX_PIECE);
}
}

extern "C" uint32_t ito_lt_torrent_inspect_metainfo(uint8_t const* meta, uint32_t length,
    ito_lt_metainfo* result, ito_lt_file* files, uint32_t capacity) noexcept
try {
    if (!length || length > ITO_LT_MAX_META || !capacity || capacity > ITO_LT_MAX_FILES
        || !disjoint(result, files, capacity) || !disjoint(result, meta, length)
        || !disjoint(files, capacity, meta, length)) return ITO_LT_INVALID;
    if (!ito_lt_library_version()) return ITO_LT_FAILED;
    auto const parsed = ito::native::torrent::parse_metainfo(meta, length);
    if (!parsed || static_cast<uint32_t>(parsed->num_files()) > capacity) return ITO_LT_INVALID;

    auto const& hashes = parsed->info_hashes();
    if (!hashes.has_v1() && !hashes.has_v2()) return ITO_LT_INVALID;
    ito_lt_metainfo output{};
    output.piece_length = static_cast<uint32_t>(parsed->piece_length());
    output.file_count = static_cast<uint32_t>(parsed->num_files());
    output.has_required_piece_layers = ito::native::torrent::has_required_piece_layers(*parsed);
    std::copy(hashes.v1.begin(), hashes.v1.end(), output.v1);
    std::copy(hashes.v2.begin(), hashes.v2.end(), output.v2);

    // Finish every fallible operation before publishing either output.
    auto const& layout = parsed->files();
    std::vector<ito_lt_file> slots;
    slots.reserve(output.file_count);
    for (auto slot : layout.file_range())
        slots.push_back({static_cast<uint64_t>(layout.file_size(slot)), layout.pad_file_at(slot), 0});
    std::copy(slots.begin(), slots.end(), files);
    *result = output;
    return ITO_LT_OK;
} catch (...) {
    return ITO_LT_FAILED;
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
    return call(session, Entry::magnet, [&](Owner& current) {
        return current.magnet(magnet, length);
    }, magnet && length && length <= ITO_LT_MAX_MAGNET);
}

extern "C" uint32_t ito_lt_torrent_start(uint64_t session) noexcept
{
    return call(session, Entry::start, [](Owner& current) { return current.start(); });
}

extern "C" uint32_t ito_lt_torrent_paused(uint64_t session, uint32_t* paused) noexcept
{
    return call(session, Entry::paused, [&](Owner& current) {
        return current.paused(*paused);
    }, aligned(paused));
}

extern "C" uint32_t ito_lt_torrent_reset(uint64_t session) noexcept
{
    return call(session, Entry::reset, [](Owner& current) { return current.reset(); });
}

extern "C" uint32_t ito_lt_torrent_recheck(uint64_t session, uint32_t piece,
                                          uint8_t const* data, uint32_t length) noexcept
{
    return submit(Owner::Ingress::retained, session, piece, data, length);
}

extern "C" uint32_t ito_lt_torrent_restart_ready(uint64_t session, uint32_t piece,
                                                 uint32_t* available) noexcept
{
    return call(session, Entry::restart_ready, [&](Owner& current) {
        return current.restart_ready(piece, *available);
    }, aligned(available));
}

extern "C" uint32_t ito_lt_torrent_restart_piece(uint64_t session, uint32_t piece,
                                                 uint8_t const* data, uint32_t length) noexcept
{
    return submit(Owner::Ingress::restart, session, piece, data, length);
}

extern "C" uint32_t ito_lt_torrent_capture(uint64_t session, uint8_t* candidates,
                                           uint32_t capacity, uint32_t* count) noexcept
{
    return call(session, Entry::capture, [&](Owner& current) {
        return current.capture(candidates, capacity, *count);
    }, sized_output(count, candidates, capacity, ITO_LT_MAX_PIECES));
}

extern "C" uint32_t ito_lt_torrent_load(uint64_t session, uint8_t const* meta, uint32_t length) noexcept
{
    return call(session, Entry::load, [&](Owner& current) {
        return current.load(meta, length);
    }, meta && length && length <= ITO_LT_MAX_META);
}

extern "C" uint32_t ito_lt_torrent_inspect(uint64_t session, ito_lt_snapshot* snapshot,
                                           ito_lt_file* files, uint32_t capacity) noexcept
{
    return call(session, Entry::inspect, [&](Owner& current) {
        return current.inspect(*snapshot, files, capacity);
    }, capacity && capacity <= ITO_LT_MAX_FILES && disjoint(snapshot, files, capacity));
}

extern "C" uint32_t ito_lt_torrent_select(uint64_t session, uint8_t const* enabled,
                                          uint32_t count) noexcept
{
    return call(session, Entry::select, [&](Owner& current) {
        return current.select(enabled, count);
    }, enabled && count && count <= ITO_LT_MAX_FILES);
}

extern "C" uint32_t ito_lt_torrent_pause(uint64_t session, uint32_t paused) noexcept
{
    return call(session, Entry::pause, [&](Owner& current) {
        return current.pause(paused != 0);
    }, paused <= 1);
}

extern "C" uint32_t ito_lt_torrent_piece(uint64_t session, uint32_t piece,
                                         uint8_t const* data, uint32_t length) noexcept
{
    return submit(Owner::Ingress::offline, session, piece, data, length);
}

extern "C" uint32_t ito_lt_torrent_open_swarm(uint32_t queue_limit, uint16_t const* ports,
    uint32_t count, uint32_t download_limit, uint32_t upload_limit, uint32_t plaintext,
    uint64_t* session) noexcept
try {
    if (!queue_limit || queue_limit > ITO_LT_MAX_QUEUE || !count || count > ITO_LT_MAX_SEEDS
        || !disjoint(session, ports, count) || !Transport::valid_rate(download_limit)
        || !Transport::valid_rate(upload_limit) || plaintext > 1) return ITO_LT_INVALID;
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
    return call(session, Entry::swarm, [&](Owner& current) { return current.swarm(*observation); });
}

extern "C" uint32_t ito_lt_torrent_set_upload(uint64_t session, uint32_t enabled) noexcept
{
    return call(session, Entry::set_upload, [&](Owner& current) {
        return current.set_upload(enabled != 0);
    }, enabled <= 1);
}
