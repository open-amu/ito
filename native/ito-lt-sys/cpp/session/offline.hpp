// This bridge can observe local session counters only. Apply every network
// restriction before the worker starts and install no default extensions.
#pragma once

#include "alerts.hpp"
#include <libtorrent/session.hpp>

namespace ito::native {

inline lt::session_params offline_settings(uint32_t queue_limit)
{
    using sp = lt::settings_pack;
    sp settings;
    settings.set_str(sp::listen_interfaces, "");
    settings.set_str(sp::dht_bootstrap_nodes, "");
    for (auto key : {sp::enable_dht, sp::enable_lsd, sp::enable_upnp, sp::enable_natpmp,
                     sp::enable_ip_notifier, sp::enable_incoming_tcp, sp::enable_outgoing_tcp,
                     sp::enable_incoming_utp, sp::enable_outgoing_utp})
        settings.set_bool(key, false);
    settings.set_int(sp::alert_mask, 0);
    settings.set_int(sp::alert_queue_size, static_cast<int>(queue_limit));
    lt::session_params params(settings, {});
    params.ip_filter.add_rule(lt::make_address("0.0.0.0"), lt::make_address("255.255.255.255"),
                              lt::ip_filter::blocked);
    params.ip_filter.add_rule(lt::make_address("::"), lt::make_address("ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff"),
                              lt::ip_filter::blocked);
    return params;
}

// The native session owns its sole event loop. No session_proxy escapes,
// so destruction joins the worker before the slot becomes reusable.
struct Offline {
    explicit Offline(uint32_t queue_limit) : backend(offline_settings(queue_limit)) {}

    Alerts alerts;
    lt::session backend;
};
}
