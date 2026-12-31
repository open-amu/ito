// Synchronous release fences both late replies and the next query on
// a live traversal. Other topics keep their original routing table.
#include "session.hpp"
#include "ito_lookup.hpp"
#include <libtorrent/aux_/session_impl.hpp>
#include <libtorrent/kademlia/dht_tracker.hpp>
#include <future>
#include "../session/endpoint.hpp"
#include <libtorrent/alert_types.hpp>
#include <algorithm>

namespace ito::native::discovery {
namespace {
// No callback can run between the lifetime check and a send on this
// thread. Return only after all earlier callbacks have finished.
template<class F>
void network_turn(lt::session& backend, F work)
{
    std::packaged_task<void()> call(std::move(work));
    auto result = call.get_future();
    lt::post(backend.get_context(), [task = std::move(call)]() mutable { task(); });
    result.get();
}

bool append(ito_dht_reply& page, lt::dht_get_peers_reply_alert const& reply, bool ipv6)
{
    if (reply.num_peers() < 0 || reply.num_peers() > ITO_DHT_PEERS) return false;
    std::copy_n(reply.info_hash.data(), 20, page.topic);
    for (auto const& peer : reply.peers()) {
        auto const ip = peer.address();
        if (ip.is_v6() != ipv6 || !network::public_endpoint(ip, peer.port())) continue;
        auto const duplicate = [&](auto const& row) {
            return row.port == peer.port() && network::decode(row) == ip;
        };
        if (std::any_of(page.peers, page.peers + page.count, duplicate)) continue;
        if (page.count >= ITO_DHT_PEERS) return false;
        page.peers[page.count++] = network::encode(ip, peer.port());
    }
    return true;
}
}

void Session::retire()
{
    backend_.reset(); // No session_proxy survives this synchronous join.
    replies_.clear();
    last_.lost = 1;
    last_.bootstrapped = last_.running = last_.port = 0;
}

bool Session::drain()
{
    if (!backend_) return false;
    std::vector<lt::alert*> alerts;
    backend_->pop_alerts(&alerts);
    for (auto const* alert : alerts) {
        if (lt::alert_cast<lt::alerts_dropped_alert>(alert)
            || lt::alert_cast<lt::session_error_alert>(alert)
            || lt::alert_cast<lt::listen_failed_alert>(alert)) {
            retire();
            return false;
        }
        if (lt::alert_cast<lt::dht_bootstrap_alert>(alert)) last_.bootstrapped = 1;
        auto const* reply = lt::alert_cast<lt::dht_get_peers_reply_alert>(alert);
        if (!reply) continue;
        ito_dht_reply page{};
        if (!topics_.count(reply->info_hash)) continue;
        if (!append(page, *reply, local_.is_v6())) {
            retire();
            return false;
        }
        if (!page.count) continue;
        auto same = [&](auto const& item) { return std::equal(page.topic, page.topic + 20, item.topic); };
        if (std::count_if(replies_.begin(), replies_.end(), same) >= 8)
            replies_.erase(std::find_if(replies_.begin(), replies_.end(), same));
        replies_.push_back(page);
    }
    return true;
}

uint32_t Session::query(lt::sha1_hash const& topic, uint32_t port, uint64_t& grant)
try {
    if (!drain()) return ITO_LT_FAILED;
    if (port && read_only_) return ITO_LT_INVALID;
    if (!last_.bootstrapped) return ITO_LT_BUSY;
    auto found = topics_.find(topic);
    if (found == topics_.end() && topics_.size() >= ITO_DHT_TOPICS) return ITO_LT_INVALID;
    auto const free = std::find_if(traversals_.begin(), traversals_.end(),
                                   [](auto const& held) { return held.expired(); });
    if (read_only_ && free == traversals_.end()) return ITO_LT_BUSY;
    if (found == topics_.end()) {
        if (!next_grant_) return ITO_LT_INVALID;
        found = topics_.emplace(topic, Topic{next_grant_++, std::make_shared<bool>(true)}).first;
    }
    auto& entry = found->second;
    auto& next = port ? entry.announce : entry.lookup;
    auto const now = Clock::now();
    if (next != Clock::time_point{} && now < next) return ITO_LT_BUSY;
    next = now + std::chrono::seconds(30);
    if (read_only_) {
        auto const traversal = std::make_shared<bool>(true);
        *free = traversal;
        network_turn(*backend_, [&, session = backend_->native_handle()] {
            if (!session || !session->dht()) throw std::runtime_error("missing DHT");
            auto const deliver = [alerts = &session->alerts(), topic](auto const& peers) {
                alerts->emplace_alert<lt::dht_get_peers_reply_alert>(topic, peers);
            };
            session->dht()->get_peers(topic, LookupGrant{entry.permission, traversal, deliver});
        });
    } else if (port) backend_->dht_announce(topic, int(port));
    else backend_->dht_get_peers(topic);
    grant = entry.grant;
    return ITO_LT_OK;
} catch (...) {
    retire();
    return ITO_LT_FAILED;
}

uint32_t Session::release(uint64_t grant)
try {
    if (!read_only_) return ITO_LT_INVALID;
    if (!backend_) return ITO_LT_FAILED;
    auto const found = std::find_if(topics_.begin(), topics_.end(),
                                    [&](auto const& pair) { return pair.second.grant == grant; });
    if (found == topics_.end()) return ITO_LT_STALE;
    network_turn(*backend_, [&] { found->second.permission.reset(); });
    auto const topic = found->first;
    topics_.erase(found);
    // The last synchronous turn can still have posted an alert. Drain
    // before the caller can subscribe to this hash again.
    if (!drain()) return ITO_LT_FAILED;
    replies_.erase(std::remove_if(replies_.begin(), replies_.end(), [&](auto const& page) {
        return lt::sha1_hash(reinterpret_cast<char const*>(page.topic)) == topic;
    }), replies_.end());
    return ITO_LT_OK;
} catch (...) {
    retire();
    return ITO_LT_FAILED;
}

uint32_t Session::poll(ito_dht_reply& reply)
try {
    if (!drain()) return ITO_LT_FAILED;
    reply = replies_.empty() ? ito_dht_reply{} : replies_.front();
    if (!replies_.empty()) replies_.pop_front();
    return ITO_LT_OK;
} catch (...) {
    retire();
    return ITO_LT_FAILED;
}

uint32_t Session::status(ito_dht_status& output)
try {
    if (drain()) inspect(true);
    output = last_;
    return ITO_LT_OK;
} catch (...) {
    retire();
    return ITO_LT_FAILED;
}
}
