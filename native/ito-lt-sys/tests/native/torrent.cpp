// Exercise raw caller memory, generation separation and recovery from an
// actual lost priority notification without relying on thread scheduling.
#include "ito_lt.h"
#include "session/check.hpp"
#include <array>
#include <chrono>
#include <cstddef>
#include <iostream>
#include <string>
#include <thread>

namespace {
using contract::verify;
using Block = std::array<uint8_t, ITO_LT_BLOCK>;
static_assert(sizeof(ito_lt_request) == 24 && offsetof(ito_lt_request, kind) == 16);
static_assert(sizeof(ito_lt_file) == 16 && offsetof(ito_lt_file, enabled) == 12);
static_assert(sizeof(ito_lt_snapshot) == 48 && offsetof(ito_lt_snapshot, ingest) == 40);

uint64_t open_session(uint32_t limit)
{
    uint64_t current = 0;
    verify(ito_lt_torrent_open(limit, &current) == ITO_LT_OK && current, "open failed");
    return current;
}

// A single v1 piece containing the three bytes "abc". The tracker and URL
// seed must be stripped before admission. The fixture never needs a path.
std::string metadata()
{
    return "d8:announce16:http://127.0.0.14:infod6:lengthi3e4:name1:x12:piece lengthi16384e"
           "6:pieces20:\xa9\x99\x3e\x36\x47\x06\x81\x6a\xba\x3e\x25\x71\x78\x50\xc2\x6c"
           "\x9c\xd0\xd8\x9d" "e8:url-list16:http://127.0.0.1e";
}

uint32_t load(uint64_t current, std::string const& content)
{
    return ito_lt_torrent_load(current, reinterpret_cast<uint8_t const*>(content.data()),
                               static_cast<uint32_t>(content.size()));
}

void validate_inputs()
{
    uint64_t original = 777;
    verify(ito_lt_torrent_open(1, nullptr) == ITO_LT_INVALID, "missing owner accepted");
    for (auto limit : {0u, 1025u, UINT32_MAX})
        verify(ito_lt_torrent_open(limit, &original) == ITO_LT_INVALID && original == 777,
               "invalid threshold accepted");

    auto const current = open_session(1024);
    auto const old = current;
    uint64_t stats = 0;
    verify(ito_lt_session_open(1, &stats) == ITO_LT_OK && stats != current
           && ito_lt_session_close(current) == ITO_LT_STALE
           && ito_lt_torrent_close(stats) == ITO_LT_STALE
           && ito_lt_session_close(stats) == ITO_LT_OK, "cross-kind generation collision");

    verify(ito_lt_torrent_load(current, nullptr, 1) == ITO_LT_INVALID
           && load(current, "") == ITO_LT_INVALID
           && load(current, "de") == ITO_LT_INVALID
           && load(current, metadata() + "x") == ITO_LT_INVALID
           && load(current, std::string(ITO_LT_MAX_META + 1, 'x')) == ITO_LT_INVALID,
           "invalid metadata accepted");
    auto link = metadata();
    link.insert(link.find("6:length"), "4:attr1:l");
    verify(load(current, link) == ITO_LT_INVALID, "symlink accepted");

    ito_lt_file slot{7, 2, 3};
    ito_lt_snapshot snapshot{};
    snapshot.loss_epoch = 5;
    verify(ito_lt_torrent_inspect(current, &snapshot, &slot, 1) == ITO_LT_INVALID,
           "unloaded readback accepted");
    verify(load(current, metadata()) == ITO_LT_OK && load(current, metadata()) == ITO_LT_INVALID,
           "duplicate admission changed owner");
    for (auto capacity : {0u, 8193u, UINT32_MAX})
        verify(ito_lt_torrent_inspect(current, &snapshot, &slot, capacity) == ITO_LT_INVALID,
               "invalid layout capacity accepted");
    auto* overlap = reinterpret_cast<ito_lt_file*>(&snapshot);
    verify(ito_lt_torrent_inspect(current, nullptr, &slot, 1) == ITO_LT_INVALID
           && ito_lt_torrent_inspect(current, &snapshot, nullptr, 1) == ITO_LT_INVALID
           && ito_lt_torrent_inspect(current, &snapshot, overlap, 1) == ITO_LT_INVALID
           && snapshot.loss_epoch == 5 && slot.bytes == 7 && slot.padding == 2 && slot.enabled == 3,
           "invalid layout modified output");
    uint32_t have = 91;
    uint8_t enabled = 1;
    verify(ito_lt_torrent_pause(current, 2) == ITO_LT_INVALID
           && ito_lt_torrent_select(current, nullptr, 1) == ITO_LT_INVALID
           && ito_lt_torrent_select(current, &enabled, 0) == ITO_LT_INVALID
           && ito_lt_torrent_select(current, &enabled, ITO_LT_MAX_FILES + 1) == ITO_LT_INVALID
           && ito_lt_torrent_have(current, 0, nullptr) == ITO_LT_INVALID
           && ito_lt_torrent_have(current, UINT32_MAX, &have) == ITO_LT_INVALID && have == 91
           && ito_lt_torrent_piece(current, 0, nullptr, 3) == ITO_LT_INVALID
           && ito_lt_torrent_piece(current, 0, &enabled, 0) == ITO_LT_INVALID
           && ito_lt_torrent_piece(current, 0, &enabled, ITO_LT_MAX_PIECE + 1) == ITO_LT_INVALID,
           "invalid control accepted");
    verify(ito_lt_torrent_close(current) == ITO_LT_OK, "shutdown failed");
    auto const fresh = open_session(64);
    verify(fresh != old && load(old, metadata()) == ITO_LT_STALE
           && ito_lt_torrent_close(old) == ITO_LT_STALE
           && ito_lt_torrent_close(fresh) == ITO_LT_OK, "stale owner reached replacement");
}

void validate_disk_outputs()
{
    auto const current = open_session(64);
    Block data{};
    ito_lt_request request{41, 42, 43, 44};
    for (auto length : {0u, 16383u, 16385u, UINT32_MAX})
        verify(ito_lt_torrent_poll(current, &request, data.data(), length) == ITO_LT_INVALID,
               "invalid disk capacity accepted");
    verify(ito_lt_torrent_poll(current, nullptr, data.data(), data.size()) == ITO_LT_INVALID
           && ito_lt_torrent_poll(current, &request, nullptr, data.size()) == ITO_LT_INVALID
           && ito_lt_torrent_poll(current, &request, reinterpret_cast<uint8_t*>(&request),
                                   data.size()) == ITO_LT_INVALID
           && request.ticket == 41 && request.offset == 42 && request.kind == 43
           && request.length == 44, "bad disk buffers changed request");
    verify(ito_lt_torrent_poll(current, &request, data.data(), data.size()) == ITO_LT_OK
           && !request.ticket && !request.kind && !request.offset && !request.length,
           "empty poll retained stale work");
    verify(ito_lt_torrent_complete(current, 1, 1, nullptr, 1) == ITO_LT_INVALID
           && ito_lt_torrent_complete(current, 1, 2, nullptr, 0) == ITO_LT_INVALID
           && ito_lt_torrent_complete(current, 1, 1, nullptr, 0) == ITO_LT_STALE,
           "invented disk reply accepted");
    verify(ito_lt_torrent_close(current) == ITO_LT_OK, "empty shutdown failed");
}

struct Host {
    Block disk{};
    unsigned writes = 0;
    unsigned reads = 0;
    unsigned clears = 0;
    unsigned flushes = 0;

    void complete(uint64_t current, ito_lt_request request, Block const& scratch)
    {
        bool const read = request.kind == ITO_LT_READ;
        verify(!request.offset && request.length == (request.kind == ITO_LT_FLUSH ? 0u : 3u),
               "wrong disk mapping");
        if (request.kind == ITO_LT_WRITE) {
            disk = scratch;
            ++writes;
        } else if (read) {
            verify(writes > clears, "read of unwritten data");
            ++reads;
        } else if (request.kind == ITO_LT_CLEAR) {
            disk.fill(0);
            ++clears;
        } else {
            verify(request.kind == ITO_LT_FLUSH, "unknown disk request");
            ++flushes;
        }
        auto const ticket = request.ticket;
        verify(ito_lt_torrent_complete(current, ticket, 1, disk.data(), 1) == ITO_LT_INVALID
               && ito_lt_torrent_complete(current, ticket, 1, read ? disk.data() : nullptr,
                                          read ? 3 : 0) == ITO_LT_OK
               && ito_lt_torrent_complete(current, ticket, 1, nullptr, 0) == ITO_LT_STALE,
               "malformed or replayed completion advanced the disk");
    }
};

ito_lt_snapshot inspect(uint64_t current, ito_lt_file& slot, Host* host = nullptr)
{
    Block scratch{};
    ito_lt_request request{};
    verify(ito_lt_torrent_poll(current, &request, scratch.data(), scratch.size()) == ITO_LT_OK,
           "disk poll failed");
    // An all-disabled torrent can be considered finished on initial check.
    // Its flush is real work even before a user selection exists.
    if (request.ticket && host) host->complete(current, request, scratch);
    else if (request.ticket)
        verify(request.kind == ITO_LT_FLUSH
               && ito_lt_torrent_complete(current, request.ticket, 1, nullptr, 0) == ITO_LT_OK,
               "payload before authorization");
    ito_lt_snapshot snapshot{};
    verify(ito_lt_torrent_inspect(current, &snapshot, &slot, 1) == ITO_LT_OK
           && !snapshot.payload_bytes && !snapshot.reserved && snapshot.file_count == 1
           && snapshot.piece_length == ITO_LT_BLOCK && slot.bytes == 3 && !slot.padding,
           "bad snapshot");
    return snapshot;
}

void failed_piece_requires_a_completed_clear()
{
    using namespace std::chrono;
    auto const current = open_session(64);
    verify(load(current, metadata()) == ITO_LT_OK, "piece admission failed");
    Host host;
    ito_lt_file slot{};
    auto const deadline = steady_clock::now() + seconds(10);
    auto wait = [&]() {
        for (;;) {
            verify(steady_clock::now() < deadline, "disk progress stalled");
            auto const view = inspect(current, slot, &host);
            verify(!view.loss_epoch, "unexpected loss");
            if (view.idle) return view;
            std::this_thread::yield();
        }
    };
    auto const initial = wait();
    std::array<uint8_t, 3> bytes{'b', 'a', 'd'};
    auto write = [&] { return ito_lt_torrent_piece(current, 0, bytes.data(), bytes.size()); };
    verify(initial.checked && !slot.enabled && !host.writes && write() == ITO_LT_BUSY,
           "wrote before selection");
    uint8_t const enabled = 1;
    verify(ito_lt_torrent_select(current, &enabled, 1) == ITO_LT_OK && write() == ITO_LT_BUSY,
           "posted priority opened the gate");
    verify(wait().priorities == 2 && slot.enabled && !host.writes, "notification not confirmed");
    verify(ito_lt_torrent_pause(current, 1) == ITO_LT_OK && write() == ITO_LT_BUSY,
           "pause left ingest armed");
    auto const flushes = host.flushes;
    verify(wait().paused && host.flushes > flushes && write() == ITO_LT_BUSY,
           "pause reported before flush");
    verify(ito_lt_torrent_pause(current, 0) == ITO_LT_OK && !wait().paused, "resume failed");
    verify(write() == ITO_LT_OK && write() == ITO_LT_BUSY, "parallel piece admitted");
    bytes = {'a', 'b', 'c'};
    auto const rejected = wait();
    uint32_t have = 9;
    verify(rejected.ingest == 2 && host.writes == 1 && host.reads == 1 && host.clears == 1
           && ito_lt_torrent_have(current, 0, &have) == ITO_LT_OK && !have,
           "bad bytes verified or missing clear");
    verify(write() == ITO_LT_OK, "retry denied");
    auto const verified = wait();
    verify(!verified.ingest && host.writes == 2 && host.reads == 2 && host.clears == 1
           && ito_lt_torrent_have(current, 0, &have) == ITO_LT_OK && have == 1
           && write() == ITO_LT_INVALID, "verified piece overwritten or missing");
    verify(ito_lt_torrent_close(current) == ITO_LT_OK, "piece shutdown failed");
}

void loss_requires_survey()
{
    using namespace std::chrono;
    auto const current = open_session(1);
    verify(load(current, metadata()) == ITO_LT_OK, "local admission failed");
    ito_lt_file slot{};
    auto const deadline = steady_clock::now() + seconds(10);
    auto initial = inspect(current, slot);
    while (!initial.checked || !initial.idle) {
        verify(steady_clock::now() < deadline, "admission stalled");
        std::this_thread::yield();
        initial = inspect(current, slot);
    }
    verify(!slot.enabled && !initial.priorities, "selection gate opened at admission");
    uint8_t enabled = 1;
    for (unsigned i = 0; i < ITO_LT_MAX_REQUESTS; ++i)
        verify(ito_lt_torrent_post_stats(current) == ITO_LT_OK, "early diagnostic limit");
    verify(ito_lt_torrent_post_stats(current) == ITO_LT_BUSY
           && ito_lt_torrent_select(current, &enabled, 1) == ITO_LT_OK, "priority not submitted");
    auto observed = inspect(current, slot);
    verify(observed.loss_epoch > initial.loss_epoch && observed.priorities == 1,
           "loss was hidden or treated as proof");
    uint8_t const payload[]{'a', 'b', 'c'};
    verify(ito_lt_torrent_piece(current, 0, payload, sizeof(payload)) == ITO_LT_BUSY,
           "new loss left ingest armed");
    while (observed.priorities != 3 || !observed.idle) {
        verify(steady_clock::now() < deadline, "independent survey stalled");
        std::this_thread::yield();
        observed = inspect(current, slot);
    }
    verify(slot.enabled && observed.checked && observed.loss_epoch > initial.loss_epoch,
           "incomplete readback after loss");
    verify(ito_lt_torrent_close(current) == ITO_LT_OK, "loss shutdown failed");
}
}

int main()
try {
    verify(ito_lt_abi_version() == 3 && ito_lt_library_version() == 20016, "native handshake");
    validate_inputs();
    validate_disk_outputs();
    loss_requires_survey();
    failed_piece_requires_a_completed_clear();
    return 0;
} catch (std::exception const& error) {
    std::cerr << error.what() << '\n';
    return 1;
}
