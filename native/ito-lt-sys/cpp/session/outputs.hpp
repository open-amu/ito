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

template <class Header, class Item>
bool disjoint(Header* header, Item* items, uint32_t count) noexcept
{
    if (!aligned(header) || !aligned(items)) return false;
    auto const left = reinterpret_cast<uintptr_t>(header);
    auto const right = reinterpret_cast<uintptr_t>(items);
    return left < right ? right - left >= sizeof(Header) : left - right >= sizeof(Item) * count;
}

template <class Item>
bool sized_output(uint32_t* length, Item* items, uint32_t capacity, uint32_t limit) noexcept
{
    if (!capacity) return aligned(length) && items == nullptr;
    return capacity <= limit && disjoint(length, items, capacity);
}
}
