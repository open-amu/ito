// No sockets may open until every bootstrap node and output has passed
// validation. A handle from another registry never authorizes discovery.
#pragma once

#include "../length.hpp"
#include "ito_discovery.h"
#include "check.hpp"
#include "discovery/grants.hpp"
#include "../../../cpp/discovery/authority.hpp"
#include <array>
#include <cstddef>

namespace contract {
static_assert(sizeof(ito_dht_status) == 40 && offsetof(ito_dht_status, running) == 16);
static_assert(offsetof(ito_dht_status, mode) == 20);
static_assert(ITO_DHT_NODE == 0 && ITO_DHT_READ_ONLY == 1 && ITO_DHT_CLIENT == 2);
static_assert(sizeof(ito_dht_reply) == 3096 && offsetof(ito_dht_reply, peers) == 24);

inline void discovery_nat_contract()
{
    using namespace ito::native;
    constexpr ito_lt_endpoint router{4, {12, 0, 0, 1}, 1024};
    uint64_t handle = 777;
    for (auto address : {"10.0.0.1", "10.255.255.254", "172.16.0.1", "172.31.255.254",
                         "192.168.0.1", "192.168.255.254",
                         "100.64.0.0", "100.64.0.1", "100.127.255.255"}) {
        auto const ip = lt::make_address(address);
        auto const local = network::encode(ip, 0);
        auto const remote = network::encode(ip, 1024);
        verify(discovery::may_bind(ip, ITO_DHT_READ_ONLY), "read-only DHT rejected a NAT source");
        verify(!discovery::may_bind(ip, ITO_DHT_NODE) && !discovery::may_bind(ip, ITO_DHT_CLIENT)
               && !network::public_endpoint(ip, 1024),
               "NAT address granted announcement or remote authority");
        verify(ito_lt_dht_open(local, &router, 1, 0, &handle) == ITO_LT_INVALID
               && ito_lt_dht_open(local, &router, 1, ITO_DHT_CLIENT, &handle) == ITO_LT_INVALID
               && ito_lt_dht_open(local, &remote, 1, 1, &handle) == ITO_LT_INVALID
               && handle == 777, "NAT binding allowed announcement or nonpublic router");
    }
    for (auto address : {"::ffff:100.64.0.1", "127.0.0.1", "169.254.0.1", "::ffff:192.168.0.1", "fd00::1"})
        verify(!discovery::may_bind(lt::make_address(address), ITO_DHT_READ_ONLY), "unexpected read-only source");
    for (auto address : {"12.0.0.1", "2001:4860::1"})
        verify(discovery::may_bind(lt::make_address(address), ITO_DHT_CLIENT), "public client bind denied");
}

inline void discovery_family_contract()
{
    constexpr ito_lt_endpoint local4{4, {12, 0, 0, 1}, 0};
    constexpr ito_lt_endpoint local6{6, {0x20, 1, 0x48, 0x60}, 0};
    auto node4 = local4;
    auto node6 = local6;
    node4.port = node6.port = 1024;
    uint64_t handle = 777;
    auto const reject = [&](ito_lt_endpoint local, ito_lt_endpoint node) {
        verify(ito_lt_dht_open(local, &node, 1, 1, &handle) == ITO_LT_INVALID && handle == 777,
               "invalid discovery family or address reached a socket");
    };
    reject(local4, node6);
    reject(local6, node4);
    reject(node6, node6);
    reject(local6, {6, {0x20, 1, 0x0d, 0xb8}, 1024});
    reject(local6, {6, {0x20, 2}, 1024});
    reject({6, {0xfe, 0x80}, 0}, node6);
    reject({6, {}, 0}, node6);
    reject({7, {0x20, 1, 0x48, 0x60}, 0}, node6);
    reject(local4, {4, {12, 0, 0, 1, 1}, 1024});
    for (auto port : {0u, 1023u, 65536u, UINT32_MAX}) {
        node6.port = port;
        reject(local6, node6);
    }
}

inline void discovery_contract(uint64_t offline)
{
    discovery_family_contract();
    discovery_nat_contract();
    discovery_grants();
    discovery_limits();
    constexpr ito_lt_endpoint local{4, {12, 0, 0, 1}, 0};
    alignas(uint64_t) std::array<ito_lt_endpoint, ITO_DHT_BOOTSTRAP> nodes{};
    for (uint32_t i = 0; i < nodes.size(); ++i) {
        nodes[i] = local;
        nodes[i].port = 1024 + i;
    }
    auto* data = nodes.data();
    uint64_t handle = 777;
    for (auto count : {0u, ITO_DHT_BOOTSTRAP + 1u, UINT32_MAX})
        verify(ito_lt_dht_open(local, data, count, 1, &handle) == ITO_LT_INVALID,
               "unbounded bootstrap");
    verify(ito_lt_dht_open(local, nullptr, 1, 1, &handle) == ITO_LT_INVALID
           && ito_lt_dht_open(local, data, 1, 1, nullptr) == ITO_LT_INVALID
           && ito_lt_dht_open(local, data, 1, 3, &handle) == ITO_LT_INVALID
           && ito_lt_dht_open(local, data, 1, UINT32_MAX, &handle) == ITO_LT_INVALID
           && ito_lt_dht_open(local, data, 1, 1, reinterpret_cast<uint64_t*>(data)) == ITO_LT_INVALID,
           "invalid discovery arguments");
    for (auto address : std::array<ito_lt_endpoint, 6>{{
            {4, {}, 0}, {4, {127, 0, 0, 1}, 0}, {4, {169, 254, 0, 1}, 0},
            {4, {192, 0, 2, 1}, 0}, {4, {224, 0, 0, 1}, 0}, {4, {255, 255, 255, 255}, 0}}}) {
        verify(ito_lt_dht_open(address, data, 1, 1, &handle) == ITO_LT_INVALID, "local interface");
        nodes.back() = address;
        nodes.back().port = 65535;
        verify(ito_lt_dht_open(local, data, contract::abi_length(nodes.size()), 1, &handle) == ITO_LT_INVALID,
               "bootstrap tail escaped filtering");
    }
    for (auto port : {0u, 1023u, 1024u, 65536u, UINT32_MAX}) {
        nodes.back() = local;
        nodes.back().port = port;
        verify(ito_lt_dht_open(local, data, contract::abi_length(nodes.size()), 1, &handle) == ITO_LT_INVALID,
               "bad port or duplicate bootstrap");
    }
    verify(handle == 777, "invalid open issued a handle");

    uint64_t grant = 5;
    uint8_t topic[20]{};
    verify(ito_lt_dht_query(offline, topic, 20, 0, &grant) == ITO_LT_INVALID
           && ito_lt_dht_query(offline, nullptr, 20, 0, &grant) == ITO_LT_INVALID,
           "missing topic");
    topic[0] = 1;
    verify(ito_lt_dht_query(offline, topic, 20, 0, nullptr) == ITO_LT_INVALID
           && ito_lt_dht_query(offline, topic, 20, 0, reinterpret_cast<uint64_t*>(topic)) == ITO_LT_INVALID
           && ito_lt_dht_release(offline, 0) == ITO_LT_INVALID
           && ito_lt_dht_release(offline, 5) == ITO_LT_STALE, "invalid lookup grant");
    for (auto size : {0u, 19u, 21u, UINT32_MAX})
        verify(ito_lt_dht_query(offline, topic, size, 0, &grant) == ITO_LT_INVALID, "bad topic size");
    for (auto port : {1023u, 65536u, UINT32_MAX})
        verify(ito_lt_dht_query(offline, topic, 20, port, &grant) == ITO_LT_INVALID, "bad announce port");
    for (auto port : {0u, 1024u, 65535u})
        verify(ito_lt_dht_query(offline, topic, 20, port, &grant) == ITO_LT_STALE, "wrong discovery slot");
    verify(grant == 5, "failed query changed the grant");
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
