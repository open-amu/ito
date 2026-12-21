// A receive can deliver every complete block in a peer's buffer after the
// first throttle. Hold host I/O until the whole swarm has submitted its work.
#pragma once

#include "layout.hpp"
#include <libtorrent/disk_observer.hpp>
#include <libtorrent/hasher.hpp>

namespace contract::disk {
struct BurstPeer final : lt::disk_observer {
    int completed = 0;
    int wakes = 0;
    void on_disk() override { ++wakes; }
};

inline void eight_full_peer_buffers_can_finish_four_maximum_pieces_during_playback()
{
    constexpr int peers = 8;
    constexpr int receive = 2 * 1024 * 1024;
    constexpr int width = ITO_LT_MAX_PIECE;
    constexpr int playback = ITO_LT_MAX_READ_BYTES;
    constexpr int pieces = peers * receive / width;
    static_assert(receive == 128 * block && width == 2 * receive && playback == 2 * width);
    std::array<std::shared_ptr<BurstPeer>, peers> sources;
    for (auto& source : sources) source = std::make_shared<BurstPeer>();
    Fixture f(sized(width, playback / width + pieces));

    // Keep two 4 MiB playback reads pending. The host holds their first
    // block so no disk admission can race a completed callback.
    int played = 0;
    std::string const frame(block, 'p');
    for (int at = 0; at < playback; at += block) {
        f.disk->async_read(f.storage, {lt::piece_index_t{at / width}, at % width, block},
            [&, at](auto bytes, auto const& error) {
                verify(!error && bytes && bytes.size() == block && played == at
                       && frame.compare(0, block, bytes.data(), block) == 0, "playback lost bytes");
                played += block;
            });
    }
    auto const held = f.take(ITO_LT_READ, 0, block);
    int verified = 0;
    for (int index = 0; index < pieces; ++index) {
        lt::piece_index_t const piece{playback / width + index};
        lt::hasher expected;
        for (int at = 0; at < width; at += block) {
            int const source = index * 2 + at / receive;
            std::string const payload(block, static_cast<char>('a' + source));
            expected.update(payload.data(), block);
            f.disk->async_write(f.storage, {piece, at, block}, payload.data(), sources[source],
                [&, source, at](auto const& error) {
                    verify(!error && played == playback && sources[source]->completed == at % receive,
                           "lost or reordered peer block");
                    sources[source]->completed += block;
                });
        }
        auto const flags = lt::disk_interface::v1_hash | lt::disk_interface::flush_piece;
        f.disk->async_hash(f.storage, piece, {}, flags,
            [&, index, piece, hash = expected.final()](auto actual, auto digest, auto const& error) {
                verify(!error && actual == piece && digest == hash && verified == index,
                       "lost or incorrect piece hash");
                ++verified;
            });
    }
    verify(!f.host.failed(), "eight full peer buffers exhausted the shared disk budget");
    bool paused = false;
    f.disk->async_stop_torrent(f.storage, [&] {
        verify(verified == pieces && !paused, "pause crossed a pending hash");
        paused = true;
    });
    verify(!f.host.failed() && !f.network.poll_one(), "admission bypassed held playback");

    verify(f.host.complete(held, 1, reinterpret_cast<uint8_t const*>(frame.data()), block)
           == ITO_LT_OK, "held playback ticket was revoked");
    f.next();
    for (int at = block; at < playback; at += block) {
        f.supply(at, frame);
        f.next();
    }
    for (int index = 0; index < pieces; ++index) {
        int const start = playback + index * width;
        std::string stored;
        stored.reserve(width);
        for (int at = 0; at < width; at += block) {
            auto const ticket = f.take(ITO_LT_WRITE, start + at, block);
            stored.append(reinterpret_cast<char const*>(f.data.data()), block);
            verify(f.host.complete(ticket, 1, nullptr, 0) == ITO_LT_OK, "peer write rejected");
            f.next();
        }
        for (int at = 0; at < width; at += block)
            f.supply(start + at, stored.substr(at, block));
        f.acknowledge(ITO_LT_FLUSH);
        for (auto const& source : sources) verify(!source->wakes, "bridge woke peer before drain");
        f.next();
    }
    for (auto const& source : sources)
        verify(source->completed == receive && source->wakes == 1, "incorrect peer completion");
    f.acknowledge(ITO_LT_FLUSH);
    f.next();
    verify(paused && f.host.idle() && f.host.checked() && !f.host.failed() && !f.network.poll_one(),
           "full receive left the session unusable");
}

// Small pieces maximize the number of hashes per receive. A mismatched
// digest makes libtorrent submit a clear inside the hash completion, before
// the bridge has released that job. Hold every clear until all are pending.
inline void a_hash_mismatch_per_block_preserves_every_clear_and_allows_retry()
{
    constexpr int peers = 8;
    constexpr int blocks_per_peer = 128;
    constexpr int pieces = peers * blocks_per_peer;
    std::array<std::shared_ptr<BurstPeer>, peers> sources;
    for (auto& source : sources) source = std::make_shared<BurstPeer>();
    std::string const bad(block, 'x');
    std::string const good(block, 'g');
    auto const wanted = lt::hasher(good.data(), block).final();
    auto const damaged = lt::hasher(bad.data(), block).final();
    int written = 0;
    int hashed = 0;
    int cleared = 0;
    Fixture f(sized(block, pieces));
    for (int i = 0; i < pieces; ++i) {
        lt::piece_index_t const piece{i};
        f.disk->async_write(f.storage, {piece, 0, block}, bad.data(), sources[i / blocks_per_peer],
            [&, i](auto const& error) {
                verify(!error && written == i, "missing single-block write");
                ++written;
            });
        f.disk->async_hash(f.storage, piece, {}, lt::disk_interface::v1_hash,
            [&, i, piece](auto actual, auto digest, auto const& error) {
                verify(!error && actual == piece && digest == damaged && digest != wanted
                       && hashed == i && written == i + 1, "missing mismatched digest");
                ++hashed;
                f.disk->async_clear_piece(f.storage, piece, [&, i, piece](auto result) {
                    verify(result == piece && cleared == i && hashed == pieces,
                           "clear skipped or overtook a pending operation");
                    ++cleared;
                });
            });
    }
    verify(!f.host.failed(), "one hash per block exhausted the download budget");
    for (int i = 0; i < pieces; ++i) {
        f.acknowledge(ITO_LT_WRITE, i * block, block);
        f.next();
        f.supply(i * block, bad);
        f.next();
        verify(!f.host.failed() && !cleared, "a pending clear exhausted the fence budget");
    }
    bool paused = false;
    f.disk->async_stop_torrent(f.storage, [&] {
        verify(cleared == pieces && f.host.clear_epoch() == pieces, "pause passed a pending clear");
        paused = true;
    });
    verify(!f.host.failed() && f.host.clear_epoch() == 0 && !f.network.poll_one(),
           "clear became visible before the host replied");
    for (int i = 0; i < pieces; ++i) {
        f.acknowledge(ITO_LT_CLEAR, i * block, block);
        f.next();
    }
    f.acknowledge(ITO_LT_FLUSH);
    f.next();
    verify(paused && !f.host.failed() && f.host.idle(), "pause did not drain");

    lt::piece_index_t const retry{pieces - 1};
    bool checked = false;
    verify(!f.disk->async_write(f.storage, {retry, 0, block}, good.data(), sources.back(),
        [](auto const& error) { verify(!error, "retry write failed"); }), "retry remained throttled");
    f.disk->async_hash(f.storage, retry, {}, lt::disk_interface::v1_hash,
        [&](auto piece, auto digest, auto const& error) {
            verify(!error && piece == retry && digest == wanted, "retry verification failed");
            checked = true;
        });
    auto const ticket = f.take(ITO_LT_WRITE, (pieces - 1) * block, block);
    verify(good.compare(0, block, reinterpret_cast<char const*>(f.data.data()), block) == 0
           && f.host.complete(ticket, 1, nullptr, 0) == ITO_LT_OK, "retry bytes lost");
    f.next();
    f.supply((pieces - 1) * block, good);
    f.next();
    verify(checked && f.host.idle() && !f.host.failed() && !f.network.poll_one(),
           "cleared piece could not be downloaded again");
}
}
