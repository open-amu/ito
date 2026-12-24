// Use the independent upstream implementation as the reference even when
// the platform selects a hardware-accelerated payload digest.
#pragma once

#include "fixture.hpp"
#include "../../../cpp/disk/leaf.hpp"

namespace contract::disk {
inline void invalid_leaf_inputs_leave_the_previous_output_untouched()
{
    std::array<char, block + 1> bytes{};
    auto const previous = lt::hasher256("old", 3).final();
    auto output = previous;
    for (int n : {-1, 0, block + 1})
        verify(!ito::native::disk::v2_leaf(bytes.data(), n, output)
               && output == previous, "invalid leaf length changed output");
    verify(!ito::native::disk::v2_leaf(nullptr, 1, output)
           && output == previous, "missing leaf changed output");
}

inline void full_and_short_leaves_match_upstream_at_unaligned_offsets()
{
    std::array<char, block + 1> bytes{};
    for (int i = 0; i < block + 1; ++i) bytes[i] = static_cast<char>(i % 113);
    auto const* data = bytes.data() + 1;
    lt::sha256_hash output;
    for (int size : {block, 1, 55, 56, 63, 64, 65, block - 1, 7, block}) {
        verify(ito::native::disk::v2_leaf(data, size, output)
               && output == lt::hasher256(data, size).final(), "wrong payload digest");
    }
}
}
