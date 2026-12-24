// A v2 payload leaf covers only initialized data, without implicit padding.
// Proof aggregation and Merkle parents have separate length rules.
#pragma once

#include <libtorrent/disk_interface.hpp>
#include <libtorrent/hasher.hpp>
#include <cstdint>

namespace ito::native::disk {
static_assert(lt::default_block_size == 16384 && lt::sha256_hash::size() == 32);

#if defined(__linux__) && !defined(__ANDROID__)
namespace detail {
struct Leaf {
    std::uint8_t bytes[32];
    std::uint32_t ok;
};
static_assert(sizeof(Leaf) == 36);

// A private static link between the two halves of the bridge. No handle,
// allocator or writable caller buffer crosses this boundary.
extern "C" __attribute__((visibility("hidden")))
Leaf ito_native_v2_leaf(std::uint8_t const*, std::uint32_t) noexcept;
}
#endif

inline bool v2_leaf(char const* input, int size, lt::sha256_hash& output) noexcept
{
    if (!input || size <= 0 || size > lt::default_block_size) return false;
#if defined(__linux__) && !defined(__ANDROID__)
    auto const result = detail::ito_native_v2_leaf(
        reinterpret_cast<std::uint8_t const*>(input), static_cast<std::uint32_t>(size));
    if (result.ok != 1) return false;
    output.assign(reinterpret_cast<char const*>(result.bytes));
#else
    try {
        output = lt::hasher256(input, size).final();
    } catch (...) {
        return false;
    }
#endif
    return true;
}
}
