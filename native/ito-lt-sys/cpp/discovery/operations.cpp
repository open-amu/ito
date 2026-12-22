// No candidate survives a lost batch, an unknown topic or a changed
// socket. Repeated calls cannot grow the outstanding traversal set.
#include "session.hpp"
#include "../session/public.hpp"
#include <libtorrent/alert_types.hpp>
#include <algorithm>

namespace ito::native::discovery {
namespace {
bool append(ito_dht_reply& page, lt::dht_get_peers_reply_alert const& reply)
{
    if (reply.num_peers() < 0 || reply.num_peers() > ITO_DHT_PEERS) return false;
    std::copy_n(reply.info_hash.data(), 20, page.topic);
    for (auto const& peer : reply.peers()) {
        if (!peer.address().is_v4()) continue;
        uint32_t const address = peer.address().to_v4().to_uint();
        if (!network::public_endpoint(address, peer.port())) continue;
        auto const duplicate = [=](auto const& row) {
            return row.address == address && row.port == peer.port();
        };
        if (std::any_of(page.peers, page.peers + page.count, duplicate)) continue;
        if (page.count >= ITO_DHT_PEERS) return false;
        page.peers[page.count++] = {address, peer.port()};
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
        if (!topics_.count(reply->info_hash) || !append(page, *reply)
            || (page.count && replies_.size() == 64)) {
            retire();
            return false;
        }
        if (page.count) replies_.push_back(page);
    }
    return true;
}

uint32_t Session::query(lt::sha1_hash const& topic, uint32_t port)
try {
    if (!drain()) return ITO_LT_FAILED;
    if (port && read_only_) return ITO_LT_INVALID;
    if (!last_.bootstrapped) return ITO_LT_BUSY;
    if (!topics_.count(topic) && topics_.size() >= ITO_DHT_TOPICS) return ITO_LT_INVALID;
    auto& entry = topics_[topic];
    auto& next = port ? entry.announce : entry.lookup;
    auto const now = Clock::now();
    if (next != Clock::time_point{} && now < next) return ITO_LT_BUSY;
    next = now + std::chrono::seconds(30);
    if (port) backend_->dht_announce(topic, int(port));
    else backend_->dht_get_peers(topic);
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
