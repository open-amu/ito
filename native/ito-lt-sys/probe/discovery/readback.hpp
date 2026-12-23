// Poll real alerts to synchronize observations with the network thread.
// No timer is used to infer absence or order of a packet.
#pragma once

#include "node.hpp"
#include <libtorrent/alert_types.hpp>
#include <libtorrent/session_stats.hpp>

namespace ito::discovery {
template <typename Event, typename Check>
void wait(lt::session& session, Check check)
{
    using namespace std::chrono_literals;
    auto const deadline = std::chrono::steady_clock::now() + 3s;
    for (;;) {
        auto const now = std::chrono::steady_clock::now();
        require(now < deadline && session.wait_for_alert(deadline - now), "missing session alert");
        std::vector<lt::alert*> alerts;
        session.pop_alerts(&alerts);
        bool found = false;
        for (auto const* alert : alerts) {
            require(!lt::alert_cast<lt::alerts_dropped_alert>(alert)
                        && !lt::alert_cast<lt::listen_failed_alert>(alert),
                    "lost alert or listener");
            if (auto const* event = lt::alert_cast<Event>(alert)) {
                check(*event);
                found = true;
            }
        }
        if (found) return;
    }
}

struct Packets {
    int64_t sent = 0;
    int64_t dropped = 0;
};

inline Packets read(lt::session& session)
{
    Packets result;
    session.post_session_stats();
    wait<lt::session_stats_alert>(session, [&](auto const& event) {
        auto value = [&](char const* key) {
            int const index = lt::find_metric_idx(key);
            require(index >= 0 && index < event.counters().size(), "missing packet metric");
            return event.counters()[index];
        };
        result = {value("dht.dht_messages_out"), value("dht.dht_messages_out_dropped")};
    });
    return result;
}
}
