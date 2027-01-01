// The process can exit while a detached host is still retiring a session.
// Only the explicit closer may destroy an owner after fencing its calls.
#pragma once

#include "slots.hpp"
#include <cstddef>
#include <new>

namespace ito::native {
template <class Session, SessionKind Kind = SessionKind::stats>
Slots<Session, Kind>& process_slots()
{
    using Table = Slots<Session, Kind>;
    // Keep exactly one fixed table per existing role. There is no atexit
    // destructor racing the worker. A normal close still joins and frees
    // every session, retaining only the table and its generation counters.
    alignas(Table) static std::byte storage[sizeof(Table)];
    static auto* const table = ::new (static_cast<void*>(storage)) Table;
    return *table;
}
}
