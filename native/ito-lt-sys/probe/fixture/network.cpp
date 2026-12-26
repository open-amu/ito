// No default plugins, public interfaces or automatic discovery on either side.
#include "network.hpp"
#ifdef _WIN32
#include "../../cpp/torrent/loopback/port.hpp"
#include <libtorrent/alert_types.hpp>
#include <iostream>
#include <stdexcept>
#endif

namespace probe {
#ifdef _WIN32
// A failed listener never publishes a port. Report the failing socket to
// the supervisor before it sees EOF, without changing the stdout protocol.
void check_listener(lt::alert const* event)
{
    auto const* failure = lt::alert_cast<lt::listen_failed_alert>(event);
    if (!failure) return;
    std::cerr << "loopback listener failed, operation " << static_cast<int>(failure->op)
              << ", socket type " << static_cast<int>(failure->socket_type)
              << ", port " << failure->port << ", error " << failure->error.value() << '\n';
    throw std::runtime_error("loopback listener unavailable");
}
#endif

lt::session_params loopback(Role role)
{
    using sp = lt::settings_pack;
    namespace category = lt::alert_category;
    sp settings;
#ifdef _WIN32
    auto const listener = ito::native::torrent::loopback::listener(settings);
    settings.set_str(sp::listen_interfaces, listener);
#else
    settings.set_str(sp::listen_interfaces, "127.0.0.1:0");
#endif
    settings.set_str(sp::outgoing_interfaces, "127.0.0.1");
    settings.set_str(sp::dht_bootstrap_nodes, "");
    // Match the managed session even where libtorrent defaults to write-through.
    settings.set_int(sp::disk_io_write_mode, sp::enable_os_cache);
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
