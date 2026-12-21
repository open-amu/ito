// Release builds exercise the same contracts as assertion-enabled builds.
#pragma once

#include <stdexcept>

namespace contract {
inline void verify(bool condition, char const* failure)
{
    if (!condition) throw std::runtime_error(failure);
}
}
