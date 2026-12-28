// A scalar output can never alias its caller-owned array. Check bounded
// capacities before comparing address differences, without pointer addition.
#pragma once

#include <cstdint>

namespace ito::native {
template <class Output>
bool aligned(Output* pointer) noexcept
{
    return pointer && reinterpret_cast<uintptr_t>(pointer) % alignof(Output) == 0;
}

template <class First, class Second>
bool disjoint(First* first, uint32_t first_count, Second* second, uint32_t second_count) noexcept
{
    if (!aligned(first) || !aligned(second)) return false;
    auto const left = reinterpret_cast<uintptr_t>(first);
    auto const right = reinterpret_cast<uintptr_t>(second);
    return left < right ? right - left >= sizeof(First) * first_count
                        : left - right >= sizeof(Second) * second_count;
}

template <class Header, class Item>
bool disjoint(Header* header, Item* items, uint32_t count) noexcept
{
    return disjoint(header, 1, items, count);
}

template <class Item>
bool sized_output(uint32_t* length, Item* items, uint32_t capacity, uint32_t limit) noexcept
{
    if (!capacity) return aligned(length) && items == nullptr;
    return capacity <= limit && disjoint(length, items, capacity);
}
}
