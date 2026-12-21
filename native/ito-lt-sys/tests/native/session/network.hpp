// Check both the serialized choices and the live session settings. Upstream
// defaults must not decide whether trackers may resolve or dial a target.
#pragma once

#include "check.hpp"
#include "../../../cpp/session/offline.hpp"

namespace contract {
inline void verify_closed_settings(lt::settings_pack const& settings, lt::ip_filter const& filter)
{
    using sp = lt::settings_pack;
    verify(settings.get_str(sp::listen_interfaces).empty()
           && settings.get_str(sp::outgoing_interfaces).empty()
           && settings.get_str(sp::dht_bootstrap_nodes).empty()
           && settings.get_int(sp::proxy_type) == sp::none, "startup route installed");
    for (auto key : {sp::enable_dht, sp::enable_lsd, sp::enable_upnp, sp::enable_natpmp,
                     sp::enable_ip_notifier, sp::enable_incoming_tcp, sp::enable_outgoing_tcp,
                     sp::enable_incoming_utp, sp::enable_outgoing_utp})
        verify(!settings.get_bool(key), "startup capability enabled");
    verify(settings.get_bool(sp::apply_ip_filter_to_trackers) && settings.get_bool(sp::ssrf_mitigation)
           && settings.get_bool(sp::no_connect_privileged_ports) && !settings.get_bool(sp::allow_idna)
           && !settings.get_bool(sp::proxy_hostnames), "tracker restrictions not enforced");
    auto const [v4, v6] = filter.export_filter();
    verify(v4.size() == 1 && v6.size() == 1 && v4.front().flags == lt::ip_filter::blocked
           && v6.front().flags == lt::ip_filter::blocked, "startup IP exception");
}

inline void closed_start_rejects_drift()
{
    using sp = lt::settings_pack;
    ito::native::Offline session(64);
    auto& backend = session.backend;
    auto const rejected = [&] {
        bool refused = false;
        try {
            ito::native::network::verify_closed(backend);
        } catch (std::runtime_error const&) {
            refused = true;
        }
        verify(refused && !backend.is_listening(), "closed startup accepted policy drift");
    };

    auto const expected = backend.get_settings();
    for (auto key : {sp::apply_ip_filter_to_trackers, sp::ssrf_mitigation,
                     sp::no_connect_privileged_ports, sp::allow_idna, sp::proxy_hostnames}) {
        sp drift;
        drift.set_bool(key, !expected.get_bool(key));
        backend.apply_settings(drift);
        rejected();
        backend.apply_settings(expected);
        ito::native::network::verify_closed(backend);
    }

    // One address in the middle of either range defeats endpoint sampling.
    auto const closed = backend.get_ip_filter();
    for (auto literal : {"198.51.100.37", "2001:db8::42"}) {
        auto hole = closed;
        auto const address = lt::make_address(literal);
        hole.add_rule(address, address, 0);
        backend.set_ip_filter(hole);
        rejected();
        backend.set_ip_filter(closed);
        ito::native::network::verify_closed(backend);
    }
}
}
