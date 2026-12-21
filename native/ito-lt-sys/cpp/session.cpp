// The ABI carries opaque generations and caller-owned copies only.
// No operation holds a registry lock across a libtorrent call.
#include "ito_lt.h"
#include "session/offline.hpp"
#include "session/slots.hpp"

namespace {
using ito::native::Offline;

ito::native::Slots<Offline>& sessions()
{
    static ito::native::Slots<Offline> registry;
    return registry;
}

template <class Output>
bool aligned(Output* pointer) noexcept
{
    return pointer && reinterpret_cast<uintptr_t>(pointer) % alignof(Output) == 0;
}

bool valid_page(ito_lt_alert* alerts, uint32_t capacity, ito_lt_batch* batch) noexcept
{
    if (!aligned(alerts) || !aligned(batch) || !capacity || capacity > ITO_LT_MAX_PAGE)
        return false;
    auto const start = reinterpret_cast<uintptr_t>(alerts);
    auto const result = reinterpret_cast<uintptr_t>(batch);
    return result < start ? start - result >= sizeof(*batch)
                          : result - start >= sizeof(*alerts) * capacity;
}
}

extern "C" uint32_t ito_lt_session_open(uint32_t queue_limit, uint64_t* session) noexcept
try {
    if (!aligned(session) || !queue_limit || queue_limit > ITO_LT_MAX_QUEUE) return ITO_LT_INVALID;
    if (!ito_lt_library_version()) return ITO_LT_FAILED;
    return sessions().open(queue_limit, *session);
} catch (...) {
    return ITO_LT_FAILED;
}

extern "C" uint32_t ito_lt_session_close(uint64_t session) noexcept
try {
    return sessions().close(session);
} catch (...) {
    return ITO_LT_FAILED;
}

extern "C" uint32_t ito_lt_session_post_stats(uint64_t session) noexcept
try {
    return sessions().call(session, [](Offline& current) {
        return current.alerts.post(current.backend);
    });
} catch (...) {
    return ITO_LT_FAILED;
}

extern "C" uint32_t ito_lt_session_poll(uint64_t session, ito_lt_alert* alerts, uint32_t capacity,
                                       ito_lt_batch* batch) noexcept
try {
    if (!valid_page(alerts, capacity, batch)) return ITO_LT_INVALID;
    return sessions().call(session, [&](Offline& current) {
        return current.alerts.poll(current.backend, alerts, capacity, *batch);
    });
} catch (...) {
    return ITO_LT_FAILED;
}
