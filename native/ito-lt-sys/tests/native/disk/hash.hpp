// Validate the v1 and v2 outputs independently, including a short block
// immediately followed by a pad file and a short final piece.
#pragma once

#include "fixture.hpp"
#include "../../../cpp/disk/read_proof.hpp"
#include <libtorrent/hasher.hpp>

namespace contract::disk {
inline void hybrid_hashes_include_padding_only_for_v1()
{
    Fixture f;
    std::array<lt::sha256_hash, 2> v2{};
    std::string const a(block, 'a');
    std::string const b(7, 'b');
    auto const aligned = b + std::string(block - 7, '\0');
    auto const flags = lt::disk_interface::v1_hash | lt::disk_interface::flush_piece;
    f.disk->async_hash(f.storage, first, v2, flags, [&](auto piece, auto digest, auto const& error) {
        verify(!error && piece == first, "hybrid hash failed");
        verify(digest == lt::hasher((a + aligned).data(), 2 * block).final(), "invalid v1 digest");
        verify(v2[0] == lt::hasher256(a.data(), block).final()
               && v2[1] == lt::hasher256(b.data(), 7).final(), "invalid v2 leaf");
    });
    f.supply(0, a);
    f.supply(block, aligned);
    f.acknowledge(ITO_LT_FLUSH);
    f.next();
    verify(f.host.idle() && !f.host.failed(), "hybrid hash never retired");
}

inline void v2_only_and_hash2_read_the_unpadded_file_range()
{
    Fixture f;
    std::array<lt::sha256_hash, 2> v2{};
    std::string const a(block, 'a');
    std::string const b(7, 'b');
    f.disk->async_hash(f.storage, first, v2, {}, [&](auto, auto const& digest, auto const& error) {
        verify(!error && digest.is_all_zeros(), "v2-only read manufactured a v1 digest");
        verify(v2[1] == lt::hasher256(b.data(), 7).final(), "v2-only short leaf");
    });
    f.supply(0, a);
    f.supply(block, b);
    f.next();
    f.disk->async_hash2(f.storage, first, block, {}, [&](auto piece, auto digest, auto const& error) {
        verify(!error && piece == first && digest == v2[1], "hash2 disagreed with full hash");
    });
    f.supply(block, b);
    f.next();
    auto const data = a + b;
    auto const size = static_cast<int>(data.size());
    verify(f.host.proof().matches(first, data.data(), size)
           && !f.host.proof().matches(first, data.data(), size - 1)
           && !f.host.proof().matches(last, data.data(), size),
           "v2 read proof crossed a piece or length boundary");
    verify(f.host.reset() && !f.host.proof().matches(first, data.data(), size),
           "v2 read proof survived reset");
}

inline void v1_final_piece_has_no_implicit_tail()
{
    Fixture f;
    std::string const tail("last-nine");
    f.disk->async_hash(f.storage, last, {}, lt::disk_interface::v1_hash,
        [&](auto piece, auto digest, auto const& error) {
            verify(!error && piece == last && digest == lt::hasher(tail.data(), 9).final(),
                   "v1 tail digest");
        });
    f.supply(2 * block, tail);
    f.next();
    verify(f.host.idle() && !f.host.failed(), "final hash never retired");
}

inline void missing_hash_slots_and_out_of_bounds_reads_never_reach_the_host()
{
    {
        Fixture f;
        std::array<lt::sha256_hash, 1> short_span{};
        f.disk->async_hash(f.storage, first, short_span, {},
            [](auto, auto, auto const& error) { verify(bool(error), "accepted short v2 output"); });
        f.next();
        f.retired();
        verify(f.host.failed(), "short span not observable");
    }
    for (int offset : {-1, 7, 2 * block}) {
        Fixture f;
        f.disk->async_hash2(f.storage, first, offset, {},
            [](auto, auto, auto const& error) { verify(bool(error), "accepted invalid v2 offset"); });
        f.next();
        f.retired();
        verify(f.host.failed(), "bad offset not observable");
    }
}
}
