// A grant owns one UDP socket and a bounded set of public topics. Native
// alerts are consumed only by the exclusive caller of its generation.
#pragma once

#include "ito_discovery.h"
#include <libtorrent/session.hpp>
#include <chrono>
#include <deque>
#include <map>

namespace ito::native::discovery {
using Clock = std::chrono::steady_clock;
using Endpoint = lt::udp::endpoint;
using Nodes = std::vector<Endpoint>;

struct Topic {
    Clock::time_point lookup{};
    Clock::time_point announce{};
};

class Session {
    lt::address const local_;
    bool const read_only_;
    std::unique_ptr<lt::session> backend_;
    std::map<lt::sha1_hash, Topic> topics_;
    std::deque<ito_dht_reply> replies_;
    ito_dht_status last_{};

    void inspect(bool active);
    bool drain();
    void retire();

public:
    Session(bool read_only, lt::address const& local, Nodes const& nodes);
    uint32_t query(lt::sha1_hash const& topic, uint32_t port);
    uint32_t poll(ito_dht_reply& reply);
    uint32_t status(ito_dht_status& output);
};
}
