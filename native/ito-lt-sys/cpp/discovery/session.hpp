// A grant owns one UDP socket and a bounded set of public topics. Native
// alerts are consumed only by the exclusive caller of its generation.
#pragma once

#include "ito_discovery.h"
#include <libtorrent/session.hpp>
#include <array>
#include <chrono>
#include <deque>
#include <map>

namespace ito::native::discovery {
using Clock = std::chrono::steady_clock;
using Endpoint = lt::udp::endpoint;
using Nodes = std::vector<Endpoint>;

struct Topic {
    uint64_t grant;
    std::shared_ptr<void> permission;
    Clock::time_point lookup{};
    Clock::time_point announce{};
};

class Session {
    lt::address const local_;
    bool const read_only_;
    std::unique_ptr<lt::session> backend_;
    uint64_t next_grant_ = 1;
    std::map<lt::sha1_hash, Topic> topics_;
    // Returning a topic never returns a traversal's memory early.
    std::array<std::weak_ptr<void>, 64> traversals_{};
    std::deque<ito_dht_reply> replies_;
    ito_dht_status last_{};

    void inspect(bool active);
    bool drain();
    void retire();

public:
    Session(bool read_only, lt::address const& local, Nodes const& nodes);
    uint32_t query(lt::sha1_hash const& topic, uint32_t port, uint64_t& grant);
    uint32_t release(uint64_t grant);
    uint32_t poll(ito_dht_reply& reply);
    uint32_t status(ito_dht_status& output);
};
}
