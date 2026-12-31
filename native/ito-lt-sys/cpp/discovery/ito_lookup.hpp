// A live traversal may outlast its grant and its successor can have
// the same topic. Check this exact lifetime before every send and reply.
#pragma once

#include <libtorrent/kademlia/get_peers.hpp>
#include <cstdint>
#include <memory>

namespace ito::native::discovery {
struct LookupGrant {
    std::uint64_t id = 0;
    int port = 0;
    std::weak_ptr<void> permission;
    std::shared_ptr<void> traversal;
    libtorrent::dht::get_peers::data_callback deliver;

    bool expired() const noexcept { return permission.expired(); }
    bool allows(int listener) const noexcept { return port && port == listener && !expired(); }

    void operator()(std::vector<libtorrent::tcp::endpoint> const& peers) const
    {
        if (!port && !expired() && deliver) deliver(peers);
    }
};
}
