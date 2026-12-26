// This bridge can observe local session counters only. Apply every network
// restriction before the worker starts and install no default extensions.
#pragma once

#include "alerts.hpp"
#include "network.hpp"

namespace ito::native {

inline lt::session_params offline_settings(uint32_t queue_limit)
{
    using sp = lt::settings_pack;
    auto settings = network::closed_settings();
    // Checkpoints and stops flush the group. Do not inherit a platform default.
    settings.set_int(sp::disk_io_write_mode, sp::enable_os_cache);
    settings.set_int(sp::alert_mask, 0);
    settings.set_int(sp::alert_queue_size, static_cast<int>(queue_limit));
    lt::session_params params(settings, {});
    params.ip_filter = network::closed_filter();
    return params;
}

// The native session owns its sole event loop. No session_proxy escapes,
// so destruction joins the worker before the slot becomes reusable.
struct Offline {
    explicit Offline(uint32_t queue_limit) : backend(offline_settings(queue_limit))
    {
        network::verify_closed(backend);
    }

    Alerts alerts;
    lt::session backend;
};
}
