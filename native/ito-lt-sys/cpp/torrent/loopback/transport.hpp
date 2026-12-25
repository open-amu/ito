// Only an explicit test grant can open a route. Check its transport
// limits before installing the route and again after worker activation.
#pragma once

#include "../receive.hpp"
#include "../send.hpp"
#include "../../session/network.hpp"
#ifdef _WIN32
#include "port.hpp"
#endif

namespace ito::native::torrent::loopback {
using sp = lt::settings_pack;

enum class Mode { metadata, encrypted, plaintext };

inline void configure(sp& settings, Mode mode)
{
    ReceiveLimits::apply(settings);
    // Metadata peers are never allowed to expand the allowlist.
    bool const swarm = mode != Mode::metadata;
    auto const policy = mode == Mode::encrypted ? sp::pe_forced : sp::pe_disabled;
    settings.set_int(sp::in_enc_policy, policy);
    settings.set_int(sp::out_enc_policy, policy);
    if (swarm) {
        settings.set_int(sp::allowed_enc_level, sp::pe_rc4);
        settings.set_bool(sp::allow_multiple_connections_per_ip, true);
        SendLimits::apply(settings);
    }
    // The metadata peer still owes v2 piece proofs while the
    // payload gate is closed. Do not discard it as upload-only.
    settings.set_bool(sp::close_redundant_connections, false);
    settings.set_int(sp::max_metadata_size, ITO_LT_MAX_META);
    settings.set_int(sp::max_piece_count, ITO_LT_MAX_PIECES);
    settings.set_int(sp::min_reconnect_time, 1);
}

inline bool limits(sp const& actual, Mode mode)
{
    bool const swarm = mode != Mode::metadata;
    auto const policy = mode == Mode::encrypted ? sp::pe_forced : sp::pe_disabled;
    return ReceiveLimits::matches(actual) && !actual.get_int(sp::allowed_fast_set_size)
        && actual.get_int(sp::in_enc_policy) == policy
        && actual.get_int(sp::out_enc_policy) == policy
        && actual.get_int(sp::max_metadata_size) == ITO_LT_MAX_META
        && actual.get_int(sp::max_piece_count) == ITO_LT_MAX_PIECES
        && (!swarm || (actual.get_int(sp::allowed_enc_level) == sp::pe_rc4
            && SendLimits::matches(actual)));
}

inline void activate(lt::session& backend, lt::port_filter const& ports, Mode mode)
{
    bool const swarm = mode != Mode::metadata;
    if (!limits(backend.get_settings(), mode)) throw std::runtime_error("unverified peer limits");

    // Apply the ordinary connection factor even on loopback.
    lt::ip_filter classes;
    auto const local = lt::make_address("127.0.0.1");
    auto const global = lt::session::global_peer_class_id;
    auto const mask = 1u << static_cast<uint32_t>(global);
    classes.add_rule(local, local, mask);
    backend.set_peer_class_filter(classes);
    backend.set_port_filter(ports);
    if (backend.get_peer_class_filter().access(local) != mask
        || backend.get_peer_class(global).connection_limit_factor != 100)
        throw std::runtime_error("unverified loopback class");
    auto filter = network::closed_filter();
    filter.add_rule(local, local, 0);
    backend.set_ip_filter(filter);
    sp route;
#ifdef _WIN32
    auto const listener = swarm ? loopback::listener(route) : "";
#else
    auto const listener = swarm ? "127.0.0.1:0" : "";
#endif
    route.set_str(sp::listen_interfaces, listener);
    route.set_str(sp::outgoing_interfaces, "127.0.0.1");
    route.set_bool(sp::enable_incoming_tcp, swarm);
    route.set_bool(sp::enable_outgoing_tcp, true);
    backend.apply_settings(std::move(route));
    auto const port = backend.listen_port();
    auto const actual = backend.get_settings();
#ifdef _WIN32
    if (swarm && (listener != "127.0.0.1:" + std::to_string(port)
                  || actual.get_int(sp::max_retry_port_bind)
                  || actual.get_bool(sp::listen_system_port_fallback)))
        throw std::runtime_error("loopback listener changed port");
#endif
    if (!network::isolated(actual) || !limits(actual, mode)
        || actual.get_bool(sp::enable_incoming_tcp) != swarm
        || !actual.get_bool(sp::enable_outgoing_tcp)
        || actual.get_str(sp::listen_interfaces) != listener
        || actual.get_str(sp::outgoing_interfaces) != "127.0.0.1"
        || backend.get_ip_filter().export_filter() != filter.export_filter()
        || (port != 0) != swarm)
        throw std::runtime_error("unverified loopback transport");
    network::verify_idle(backend, port);
}
}
