// A grant owns one UDP socket and a bounded set of public topics. Native
// alerts are consumed only by the exclusive caller of its generation.
#pragma once

#include "grants.hpp"
#include <libtorrent/session.hpp>
#include <deque>

namespace ito::native::discovery {
using Endpoint = lt::udp::endpoint;
using Nodes = std::vector<Endpoint>;

class Session {
    lt::address const local_;
    Grants grants_;
    std::deque<ito_dht_reply> replies_;
    ito_dht_status last_{};
    // Join before dropping the grants. Only a network turn may expire
    // a permission while callbacks can still run.
    std::unique_ptr<lt::session> backend_;

    void inspect(bool active);
    bool drain();
    void retire();

public:
    Session(uint32_t mode, lt::address const& local, Nodes const& nodes);
    uint32_t query(lt::sha1_hash const& topic, uint32_t port, uint64_t& grant);
    uint32_t release(uint64_t grant);
    uint32_t poll(ito_dht_reply& reply);
    uint32_t status(ito_dht_status& output);
};
}
