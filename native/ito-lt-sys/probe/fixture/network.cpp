// No default plugins, public interfaces or automatic discovery on either side.
#include "network.hpp"
#include <libtorrent/alert.hpp>

namespace probe {
lt::session_params loopback(Role role)
{
    using sp = lt::settings_pack;
    namespace category = lt::alert_category;
    sp settings;
    settings.set_str(sp::listen_interfaces, "127.0.0.1:0");
    settings.set_str(sp::outgoing_interfaces, "127.0.0.1");
    settings.set_str(sp::dht_bootstrap_nodes, "");
    for (auto key : {sp::enable_dht, sp::enable_lsd, sp::enable_upnp, sp::enable_natpmp,
                     sp::enable_incoming_utp, sp::enable_outgoing_utp})
        settings.set_bool(key, false);
    // The metadata connection can still owe the client v2 piece proofs
    // while upload_mode fences payloads. Keep both ends through selection.
    settings.set_bool(sp::close_redundant_connections, false);
    settings.set_bool(sp::enable_incoming_tcp, role == Role::seed);
    settings.set_bool(sp::enable_outgoing_tcp, role == Role::client);
    auto mask = category::error | category::status;
    if (role == Role::seed) {
        settings.set_int(sp::upload_rate_limit, 512 * 1024);
    } else {
        settings.set_int(sp::alert_queue_size, 4096);
        mask |= category::storage | category::block_progress | category::torrent_log | category::peer_log;
    }
    settings.set_int(sp::alert_mask, mask);
    lt::session_params params(settings, {});
    auto& filter = params.ip_filter;
    filter.add_rule(lt::make_address("0.0.0.0"), lt::make_address("255.255.255.255"),
                    lt::ip_filter::blocked);
    filter.add_rule(lt::make_address("::"), lt::make_address("ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff"),
                    lt::ip_filter::blocked);
    auto const local = lt::make_address("127.0.0.1");
    filter.add_rule(local, local, 0);
    return params;
}
}
