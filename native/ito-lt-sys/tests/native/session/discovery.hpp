// No sockets may open until every bootstrap node and output has passed
// validation. A handle from another registry never authorizes discovery.
#pragma once

#include "ito_discovery.h"
#include "check.hpp"
#include <array>
#include <cstddef>

namespace contract {
static_assert(sizeof(ito_dht_status) == 40 && offsetof(ito_dht_status, running) == 16);
static_assert(sizeof(ito_dht_reply) == 1048 && offsetof(ito_dht_reply, peers) == 24);

inline void discovery_contract(uint64_t offline)
{
    constexpr uint32_t local = 0x0c000001;
    alignas(uint64_t) std::array<ito_lt_endpoint, ITO_DHT_BOOTSTRAP> nodes{};
    for (uint32_t i = 0; i < nodes.size(); ++i) nodes[i] = {local, 1024 + i};
    auto* data = nodes.data();
    uint64_t handle = 777;
    for (auto count : {0u, ITO_DHT_BOOTSTRAP + 1u, UINT32_MAX})
        verify(ito_lt_dht_open(local, data, count, 1, &handle) == ITO_LT_INVALID,
               "unbounded bootstrap");
    verify(ito_lt_dht_open(local, nullptr, 1, 1, &handle) == ITO_LT_INVALID
           && ito_lt_dht_open(local, data, 1, 1, nullptr) == ITO_LT_INVALID
           && ito_lt_dht_open(local, data, 1, 2, &handle) == ITO_LT_INVALID
           && ito_lt_dht_open(local, data, 1, 1, reinterpret_cast<uint64_t*>(data)) == ITO_LT_INVALID,
           "invalid discovery arguments");
    for (auto address : {0u, 0x7f000001u, 0xc0a80001u, 0xc0000201u, 0xe0000001u, UINT32_MAX}) {
        verify(ito_lt_dht_open(address, data, 1, 1, &handle) == ITO_LT_INVALID, "local interface");
        nodes.back() = {address, 65535};
        verify(ito_lt_dht_open(local, data, nodes.size(), 1, &handle) == ITO_LT_INVALID,
               "bootstrap tail escaped filtering");
    }
    for (auto port : {0u, 1023u, 1024u, 65536u, UINT32_MAX}) {
        nodes.back() = {local, port};
        verify(ito_lt_dht_open(local, data, nodes.size(), 1, &handle) == ITO_LT_INVALID,
               "bad port or duplicate bootstrap");
    }
    verify(handle == 777, "invalid open issued a handle");

    uint8_t topic[20]{};
    verify(ito_lt_dht_query(offline, topic, 20, 0) == ITO_LT_INVALID
           && ito_lt_dht_query(offline, nullptr, 20, 0) == ITO_LT_INVALID,
           "missing topic");
    topic[0] = 1;
    for (auto size : {0u, 19u, 21u, UINT32_MAX})
        verify(ito_lt_dht_query(offline, topic, size, 0) == ITO_LT_INVALID, "bad topic size");
    for (auto port : {1023u, 65536u, UINT32_MAX})
        verify(ito_lt_dht_query(offline, topic, 20, port) == ITO_LT_INVALID, "bad announce port");
    for (auto port : {0u, 1024u, 65535u})
        verify(ito_lt_dht_query(offline, topic, 20, port) == ITO_LT_STALE, "wrong discovery slot");
    ito_dht_reply reply{};
    ito_dht_status status{};
    reply.count = status.running = 77;
    verify(ito_lt_dht_poll(offline, nullptr) == ITO_LT_INVALID
           && ito_lt_dht_inspect(offline, nullptr) == ITO_LT_INVALID
           && ito_lt_dht_poll(offline, &reply) == ITO_LT_STALE && reply.count == 77
           && ito_lt_dht_inspect(offline, &status) == ITO_LT_STALE && status.running == 77
           && ito_lt_dht_close(offline) == ITO_LT_STALE, "offline handle used for discovery");
}
}
