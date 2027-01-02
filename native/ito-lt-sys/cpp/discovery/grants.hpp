// A lookup and each announced port have independent lifetimes. RPCs
// awaiting cancellation still charge the shared traversal budget.
#pragma once

#include "ito_discovery.h"
#include "ito_lookup.hpp"
#include <algorithm>
#include <array>
#include <chrono>
#include <map>
#include <optional>

namespace ito::native::discovery {
using Clock = std::chrono::steady_clock;

class Grants {
    struct Active {
        uint64_t id = 0;
        std::shared_ptr<void> permission;
        Clock::time_point next{};
    };

    struct Topic {
        std::map<uint32_t, Active> ports;
        // A node shares the lookup grant and one deadline for all announcements.
        Clock::time_point node_announce{};
    };

    uint32_t const mode_;
    uint64_t next_ = 1;
    std::map<lt::sha1_hash, Topic> topics_;
    std::size_t announcements_ = 0;
    std::array<std::weak_ptr<void>, 64> traversals_{};

public:
    explicit Grants(uint32_t mode) : mode_(mode) {}
    uint32_t mode() const noexcept { return mode_; }

    bool lookup(lt::sha1_hash const& hash) const
    {
        auto const found = topics_.find(hash);
        return found != topics_.end() && found->second.ports.count(0);
    }

    uint32_t acquire(lt::sha1_hash const& hash, uint32_t port, Clock::time_point now, LookupGrant& request)
    {
        if (port && mode_ == ITO_DHT_READ_ONLY) return ITO_LT_INVALID;
        auto const key = mode_ == ITO_DHT_NODE ? 0u : port;
        auto const found = topics_.find(hash);
        if (found == topics_.end() && topics_.size() >= ITO_DHT_TOPICS) return ITO_LT_INVALID;
        bool const fresh = found == topics_.end() || !found->second.ports.count(key);
        if (fresh && (!next_ || (key && announcements_ >= ITO_DHT_TOPICS))) return ITO_LT_INVALID;
        std::shared_ptr<void> traversal;
        if (mode_ != ITO_DHT_NODE) {
            auto const free = std::find_if(traversals_.begin(), traversals_.end(),
                                           [](auto const& held) { return held.expired(); });
            if (free == traversals_.end()) return ITO_LT_BUSY;
            traversal = std::make_shared<bool>(true);
            *free = traversal;
        }
        auto& topic = topics_[hash];
        auto& entry = topic.ports[key];
        auto& deadline = port && !key ? topic.node_announce : entry.next;
        if (deadline != Clock::time_point{} && now < deadline) return ITO_LT_BUSY;
        if (fresh) {
            entry.id = next_++;
            entry.permission = std::make_shared<bool>(true);
            if (key) ++announcements_;
        }
        deadline = now + std::chrono::seconds(30);
        request = {entry.id, int(port), entry.permission, std::move(traversal), {}};
        return ITO_LT_OK;
    }

    using Key = std::pair<lt::sha1_hash, uint32_t>;
    std::optional<Key> release(uint64_t id)
    {
        if (mode_ == ITO_DHT_NODE) return {};
        for (auto topic = topics_.begin(); topic != topics_.end(); ++topic) {
            auto& ports = topic->second.ports;
            auto found = std::find_if(ports.begin(), ports.end(),
                                      [&](auto const& item) { return item.second.id == id; });
            if (found == ports.end()) continue;
            Key const key{topic->first, found->first};
            if (key.second) --announcements_;
            ports.erase(found);
            if (ports.empty()) topics_.erase(topic);
            return key;
        }
        return {};
    }
};
}
