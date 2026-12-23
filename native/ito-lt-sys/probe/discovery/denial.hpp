// Each check observes an actual attempt, a matching policy drop and no
// additional send. The separate loopback cap never counts as a policy drop.
#pragma once

#include "session.hpp"

namespace ito::discovery {
template <typename Request>
void blocked(lt::session& session, Node& node, Request operation)
{
    auto const before = read(session);
    operation();
    auto const after = read(session);
    require(after.sent == before.sent && after.dropped == before.dropped + 1, "missing policy drop");
    node.quiet();
}

inline void revoke(lt::session& session, Node& node, lt::sha1_hash const& topic, int port)
{
    lt::entry ping;
    ping["q"] = "ping";
    auto const allowed = node.endpoint();
    // Same port, ungranted private address. The outer loopback cap also
    // contains this request if the address policy were ever to regress.
    blocked(session, node, [&] {
        session.dht_direct_request({lt::make_address("10.0.0.1"), allowed.port()}, ping);
    });
    // Same address, ungranted port. Use a separate receiving socket.
    lt::io_context io;
    Node other(io, allowed.address());
    blocked(session, other, [&] { session.dht_direct_request(other.endpoint(), ping); });
    // Revoke during an active lifetime. The old contact is still cached
    // in the routing table and both search and announce must be filtered.
    session.set_ip_filter(local(false).ip_filter);
    blocked(session, node, [&] { session.dht_get_peers(topic); });
    blocked(session, node, [&] { session.dht_announce(topic, port); });
    blocked(session, node, [&] { session.dht_direct_request(allowed, ping); });
    require(session.is_dht_running(), "revocation disabled the test sender prematurely");
}

inline void dual(bool granted)
{
    lt::io_context io;
    Node v4(io, lt::make_address("127.0.0.1"));
    Node v6(io, lt::make_address("::1"));
    auto params = local(false, true);
    params.dht_state.nodes.push_back(v4.endpoint());
    params.dht_state.nodes6.push_back(v6.endpoint());
    if (granted) {
        for (auto const* node : {&v4, &v6}) {
            auto const ip = node->endpoint().address();
            params.ip_filter.add_rule(ip, ip, 0);
        }
    }
    lt::session session(std::move(params));
    open(session, {&v4, &v6});
    if (granted) {
        // Each node receives one native query and one foreign-family
        // lookup with the BEP 32 "want" field.
        for (auto* node : {&v4, &v6}) {
            bool const first = node->reply("get_peers");
            bool const second = node->reply("get_peers");
            require(first != second, "missing mixed-family bootstrap");
        }
    }
    auto const counts = read(session);
    require(counts.sent == (granted ? 4 : 0) && counts.dropped == (granted ? 0 : 4),
            "missing dual-stack send evidence");
    close(session);
    v4.quiet();
    v6.quiet();
}
}
