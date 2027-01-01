// No traffic is needed to exhaust the traversal budget or return a single port.
#pragma once

#include "../check.hpp"
#include "../../../../cpp/discovery/grants.hpp"

namespace contract {
inline void discovery_grants()
{
    using namespace ito::native::discovery;
    using namespace std::chrono_literals;
    auto const now = Clock::time_point{};
    lt::sha1_hash topic{};
    topic[0] = 1;
    Grants client(ITO_DHT_CLIENT);
    LookupGrant lookup, first, second, retry;
    verify(client.acquire(topic, 0, now, lookup) == ITO_LT_OK
           && client.acquire(topic, 1024, now + 1s, first) == ITO_LT_OK
           && client.acquire(topic, 65535, now + 2s, second) == ITO_LT_OK
           && lookup.id && first.id && second.id && lookup.id != first.id
           && lookup.id != second.id && first.id != second.id, "one topic needs distinct grants");
    verify(!lookup.allows(0) && !lookup.allows(1024) && first.allows(1024) && !first.allows(65535)
           && !first.allows(0), "wrong listener authorized");
    verify(client.acquire(topic, 0, now + 29s, retry) == ITO_LT_BUSY
           && client.acquire(topic, 0, now + 30s, retry) == ITO_LT_OK && retry.id == lookup.id
           && client.acquire(topic, 1024, now + 30s, retry) == ITO_LT_BUSY && retry.id == lookup.id
           && client.acquire(topic, 1024, now + 31s, retry) == ITO_LT_OK && retry.id == first.id,
           "renewal changed the grant or shared a deadline");
    int delivered = 0;
    lookup.deliver = first.deliver = second.deliver = [&](auto const&) { ++delivered; };
    first({});
    second({});
    verify(!delivered, "announcement delivered peers");
    verify(client.release(first.id) && !client.release(first.id) && retry.expired() && first.expired()
           && !first.allows(1024) && !second.expired() && !lookup.expired() && client.lookup(topic),
           "port release affected another grant");
    lookup({});
    verify(client.acquire(topic, 1024, now + 31s, retry) == ITO_LT_OK && retry.id != first.id
           && !client.release(first.id) && first.expired() && retry.allows(1024), "stale announce revived");
    verify(client.release(lookup.id) && !client.lookup(topic) && second.allows(65535) && retry.allows(1024),
           "lookup release retired a live announce");
    lookup({});
    verify(delivered == 1, "late lookup delivered peers");

    Grants reader(ITO_DHT_READ_ONLY);
    verify(reader.acquire(topic, 1024, now, first) == ITO_LT_INVALID
           && reader.acquire(topic, 0, now, first) == ITO_LT_OK && reader.release(first.id)
           && first.expired(), "read-only grant changed");
    Grants node(ITO_DHT_NODE);
    verify(node.acquire(topic, 0, now, lookup) == ITO_LT_OK
           && node.acquire(topic, 1024, now, first) == ITO_LT_OK && first.id == lookup.id
           && node.acquire(topic, 65535, now, second) == ITO_LT_BUSY && !node.release(first.id),
           "node requires full closure");
}

inline void discovery_limits()
{
    using namespace ito::native::discovery;
    auto const now = Clock::time_point{};
    lt::sha1_hash topic{};
    Grants grants(ITO_DHT_CLIENT);
    LookupGrant reply, first;
    for (uint32_t index = 1; index <= ITO_DHT_TOPICS; ++index) {
        topic[0] = static_cast<uint8_t>(index);
        verify(grants.acquire(topic, 0, now, reply) == ITO_LT_OK, "missing lookup slot");
        if (index == 1) first = reply;
    }
    auto const last = reply;
    topic[0] = ITO_DHT_TOPICS + 1;
    verify(grants.acquire(topic, 0, now, reply) == ITO_LT_INVALID
           && grants.acquire(topic, 1024, now, reply) == ITO_LT_INVALID, "extra hash acquired");
    topic[0] = 1;
    for (uint32_t port = 1024; port < 1024 + ITO_DHT_TOPICS; ++port)
        verify(grants.acquire(topic, port, now, reply) == ITO_LT_OK, "missing announcement slot");
    verify(grants.release(first.id) && !grants.lookup(topic)
           && grants.acquire(topic, 65535, now, reply) == ITO_LT_INVALID, "extra announcement acquired");
    topic[0] = ITO_DHT_TOPICS + 1;
    verify(grants.acquire(topic, 0, now, reply) == ITO_LT_INVALID && grants.release(last.id)
           && grants.acquire(topic, 0, now, reply) == ITO_LT_OK, "announcement-only hash was uncounted");

    Grants churn(ITO_DHT_CLIENT);
    std::array<LookupGrant, 64> held{};
    for (auto& grant : held)
        verify(churn.acquire(topic, 1024, now, grant) == ITO_LT_OK && churn.release(grant.id)
               && grant.expired(), "released port could not be reused");
    verify(churn.acquire(topic, 0, now, reply) == ITO_LT_BUSY, "pending replies bypassed traversal limit");
    held.front() = {};
    verify(churn.acquire(topic, 0, now, reply) == ITO_LT_OK, "finished traversal not reclaimed");
}
}
