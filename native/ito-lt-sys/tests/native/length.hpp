// Fixture buffers use host sizes. The C ABI rejects lengths outside its
// fixed width, even when a test binary uses 64-bit container sizes.
#pragma once

#include <cstddef>
#include <cstdint>
#include <stdexcept>

namespace contract {
inline uint32_t abi_length(std::size_t bytes)
{
    if (bytes > UINT32_MAX) throw std::length_error("fixture exceeds ABI length");
    return static_cast<uint32_t>(bytes);
}
}
