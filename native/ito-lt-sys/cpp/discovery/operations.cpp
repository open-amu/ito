// Synchronous release fences both late replies and the next query on
// a live traversal. Other topics keep their original routing table.
#include "session.hpp"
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
        if (!grants_.lookup(reply->info_hash)) continue;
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
    if (port && grants_.mode() == ITO_DHT_READ_ONLY) return ITO_LT_INVALID;
    if (!last_.bootstrapped) return ITO_LT_BUSY;
    LookupGrant request;
    auto const status = grants_.acquire(topic, port, Clock::now(), request);
    if (status != ITO_LT_OK) return status;
    network_turn(*backend_, [&, session = backend_->native_handle()] {
        if (!session || !session->dht()) throw std::runtime_error("missing DHT");
        auto const deliver = [alerts = &session->alerts(), topic](auto const& peers) {
            alerts->emplace_alert<lt::dht_get_peers_reply_alert>(topic, peers);
        };
        lt::dht::get_peers::data_callback callback;
        if (grants_.mode() == ITO_DHT_NODE) callback = deliver;
        else {
            if (!port) request.deliver = deliver;
            callback = request;
        }
        if (port) session->dht()->announce(topic, int(port), {}, std::move(callback));
        else session->dht()->get_peers(topic, std::move(callback));
    });
    grant = request.id;
    return ITO_LT_OK;
} catch (...) {
    retire();
    return ITO_LT_FAILED;
}

uint32_t Session::release(uint64_t grant)
try {
    if (grants_.mode() == ITO_DHT_NODE) return ITO_LT_INVALID;
    if (!backend_) return ITO_LT_FAILED;
    std::optional<Grants::Key> released;
    network_turn(*backend_, [&] { released = grants_.release(grant); });
    if (!released) return ITO_LT_STALE;
    // The last synchronous turn can still have posted an alert. Drain
    // before the caller can subscribe to this hash again.
    if (!drain()) return ITO_LT_FAILED;
    if (released->second) return ITO_LT_OK;
    replies_.erase(std::remove_if(replies_.begin(), replies_.end(), [&](auto const& page) {
        return lt::sha1_hash(reinterpret_cast<char const*>(page.topic)) == released->first;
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
