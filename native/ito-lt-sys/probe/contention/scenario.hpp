// Each scenario starts on an independent worker. The prime, if any,
// precedes the measured queue and is excluded from all ticket counts.
#pragma once

#include "disk/layout.hpp"
#include <libtorrent/create_torrent.hpp>
#include <libtorrent/hasher.hpp>
#include <libtorrent/torrent_info.hpp>
#include <algorithm>
#include <string>

namespace contention {
using contract::disk::block;
using contract::disk::Fixture;
using contract::disk::verify;
static_assert(ITO_LT_UPLOAD_JOBS == 32, "update the labels and workload together");

enum class Pattern {
    off, idle, cold, warm, tail, flush, change, regrant, revoke, write, alternate, alternate_flush
};

struct Scenario {
    Pattern pattern;
    char const* name;

    bool prime() const
    {
        return pattern == Pattern::warm || pattern == Pattern::change || pattern == Pattern::regrant;
    }

    bool alternate() const
    {
        return pattern == Pattern::alternate || pattern == Pattern::alternate_flush
            || pattern == Pattern::revoke;
    }

    bool fence() const
    {
        return pattern == Pattern::flush || pattern == Pattern::alternate_flush
            || pattern == Pattern::revoke;
    }

    int uploads() const
    {
        return pattern == Pattern::off || pattern == Pattern::idle ? 0 : ITO_LT_UPLOAD_JOBS;
    }
};

constexpr Scenario ordinary[] = {
    {Pattern::off, "off"}, {Pattern::idle, "authorized_idle"},
    {Pattern::cold, "cold32"}, {Pattern::warm, "warm32"},
    {Pattern::tail, "tail32"}, {Pattern::flush, "flush32"},
    {Pattern::change, "A_to_B"}, {Pattern::regrant, "regrant_A"},
    {Pattern::revoke, "revoke_flush32"}, {Pattern::write, "write_flush32"}
};

constexpr Scenario stress[] = {
    {Pattern::alternate, "AB32"}, {Pattern::alternate_flush, "AB_flush32"}
};

// Two whole pieces with different bytes in every 16 KiB block. A and B
// both fit in the playback budget even at maximum piece length.
struct Payload {
    int const size;
    int const blocks;
    // One host read of a cold upload fill.
    int const fill;
    lt::file_storage files;
    std::string bytes;
    std::shared_ptr<lt::torrent_info const> metadata;

    explicit Payload(int width)
        : size(width), blocks(width / block), fill(std::min(width, int(ITO_LT_MAX_TRANSFER))),
          files(contract::disk::sized(width, 2)),
          bytes(2 * width, '\0')
    {
        verify(size % block == 0 && size % fill == 0 && 2 * size <= ITO_LT_MAX_READ_BYTES,
               "playback budget");
        lt::create_torrent torrent(files, size, lt::create_torrent::v1_only);
        torrent.set_creation_date(0);
        for (int i = 0; i < 2 * blocks; ++i) {
            for (int j = 0; j < block; ++j)
                bytes[i * block + j] = static_cast<char>((i + (i / 256) * j) % 256);
        }
        for (int p = 0; p < 2; ++p)
            torrent.set_hash(lt::piece_index_t{p}, lt::hasher(bytes.data() + p * size, size).final());
        auto const encoded = torrent.generate_buf();
        metadata = std::make_shared<lt::torrent_info>(encoded, lt::from_span);
    }

    void reply(Fixture& f, uint64_t ticket, uint64_t offset, uint32_t length = block) const
    {
        verify(length && length <= bytes.size() && offset <= bytes.size() - length && offset % block == 0,
               "read offset");
        auto const* data = reinterpret_cast<uint8_t const*>(bytes.data() + offset);
        verify(f.host.complete(ticket, 1, data, length) == ITO_LT_OK, "read reply");
    }
};
}
