// Validate all caller memory and the complete bootstrap list before the
// first bind. Never substitute a hostname or default public router.
#include "session.hpp"
#include "../session/outputs.hpp"
#include "authority.hpp"
#include "../session/slots.hpp"
#include <algorithm>

namespace {
using namespace ito::native;
Slots<discovery::Session, SessionKind::discovery>& sessions()
{
    static Slots<discovery::Session, SessionKind::discovery> registry;
    return registry;
}
}

extern "C" uint32_t ito_lt_dht_open(ito_lt_endpoint local, ito_lt_endpoint const* nodes,
                                    uint32_t count, uint32_t read_only, uint64_t* session) noexcept
try {
    using namespace ito::native;
    if (!count || count > ITO_DHT_BOOTSTRAP || !disjoint(session, nodes, count)
        || local.port || !network::canonical(local) || read_only > 1) return ITO_LT_INVALID;
    auto const bind = network::decode(local);
    if (!discovery::may_bind(bind, read_only != 0)) return ITO_LT_INVALID;
    if (!ito_lt_library_version()) return ITO_LT_FAILED;
    discovery::Nodes endpoints;
    for (uint32_t i = 0; i < count; ++i) {
        auto const node = nodes[i];
        if (node.family != local.family || !network::canonical(node)) return ITO_LT_INVALID;
        auto const ip = network::decode(node);
        if (!network::public_endpoint(ip, node.port)) return ITO_LT_INVALID;
        discovery::Endpoint endpoint(ip, uint16_t(node.port));
        if (std::find(endpoints.begin(), endpoints.end(), endpoint) != endpoints.end())
            return ITO_LT_INVALID;
        endpoints.push_back(endpoint);
    }
    return sessions().open(read_only, *session, bind, endpoints);
} catch (...) {
    return ITO_LT_FAILED;
}

extern "C" uint32_t ito_lt_dht_query(uint64_t session, uint8_t const* topic, uint32_t length,
                                     uint32_t port, uint64_t* grant) noexcept
try {
    if (length != 20 || !ito::native::disjoint(grant, topic, length) || (port && port < 1024) || port > UINT16_MAX)
        return ITO_LT_INVALID;
    lt::sha1_hash const hash(reinterpret_cast<char const*>(topic));
    if (hash.is_all_zeros()) return ITO_LT_INVALID;
    return sessions().call(session, [&](auto& owner) { return owner.query(hash, port, *grant); });
} catch (...) {
    return ITO_LT_FAILED;
}

extern "C" uint32_t ito_lt_dht_release(uint64_t session, uint64_t grant) noexcept
try {
    if (!grant) return ITO_LT_INVALID;
    return sessions().call(session, [&](auto& owner) { return owner.release(grant); });
} catch (...) {
    return ITO_LT_FAILED;
}

extern "C" uint32_t ito_lt_dht_poll(uint64_t session, ito_dht_reply* reply) noexcept
try {
    if (!ito::native::aligned(reply)) return ITO_LT_INVALID;
    return sessions().call(session, [&](auto& owner) { return owner.poll(*reply); });
} catch (...) {
    return ITO_LT_FAILED;
}

extern "C" uint32_t ito_lt_dht_inspect(uint64_t session, ito_dht_status* status) noexcept
try {
    if (!ito::native::aligned(status)) return ITO_LT_INVALID;
    return sessions().call(session, [&](auto& owner) { return owner.status(*status); });
} catch (...) {
    return ITO_LT_FAILED;
}

extern "C" uint32_t ito_lt_dht_close(uint64_t session) noexcept
try {
    return sessions().close(session);
} catch (...) {
    return ITO_LT_FAILED;
}
