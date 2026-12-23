// A finite TCP envelope grants no route. An independent roster must
// account for each physical peer and every exception to closed filters.
#include "registry.hpp"
#include "tracker/proxy.hpp"
#include "tracker/listener/interface.hpp"
#include "../session/outputs.hpp"
#include <libtorrent/torrent_status.hpp>

namespace ito::native::torrent {
namespace {
using sp = lt::settings_pack;
constexpr auto global = lt::session::global_peer_class_id;

lt::ip_filter classes()
{
    // The default local class bypasses the global rate and connection limits.
    lt::ip_filter filter;
    auto const mask = 1u << static_cast<uint32_t>(global);
    filter.add_rule(lt::make_address("0.0.0.0"), lt::make_address("255.255.255.255"), mask);
    filter.add_rule(lt::make_address("::"), lt::make_address("ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff"), mask);
    return filter;
}

sp envelope(ito_lt_transport request, uint16_t proxy = 0, ito_lt_listener listener = {})
{
    // Zero would ask the backend for automatic or unlimited budgets.
    // The disabled switch has no peers and uses positive minimum settings.
    auto settings = network::closed_settings();
    ReceiveLimits::apply(settings);
    tracker::proxy::configure(settings, proxy);
    bool const enabled = request.connections != 0;
    tracker::binding(listener).configure(settings);
    settings.set_bool(sp::enable_outgoing_tcp, enabled && (!listener.port || (listener.flags & 2)));
    settings.set_int(sp::connections_limit, enabled ? static_cast<int>(request.connections) : 1);
    settings.set_int(sp::upload_rate_limit, enabled ? static_cast<int>(request.upload) : 1);
    settings.set_int(sp::download_rate_limit, enabled ? static_cast<int>(request.download) : 1);
    settings.set_int(sp::in_enc_policy, sp::pe_disabled);
    settings.set_int(sp::out_enc_policy, sp::pe_disabled);
    return settings;
}

bool equal(ito_lt_transport a, ito_lt_transport b)
{
    return a.connections == b.connections && a.download == b.download && a.upload == b.upload;
}

bool isolated(lt::torrent_handle const& handle, bool require_healthy, bool routed, bool tracked)
{
    namespace flags = lt::torrent_flags;
    auto const required = flags::disable_dht | flags::disable_lsd | flags::disable_pex
        | flags::apply_ip_filter;
    auto const status = handle.status({});
    // Disk errors can leave a torrent paused indefinitely. They forbid
    // opening and confirming a grant, but cannot mask physical closure.
    return status.handle == handle && (!require_healthy || !status.errc)
        && (status.flags & required) == required
        && (tracked || (status.flags & flags::upload_mode))
        && (routed || (!status.num_connections
            && !status.num_peers && !status.list_peers && !status.connect_candidates))
        && handle.trackers().empty() && handle.url_seeds().empty()
        && handle.http_seeds().empty();
}
}

bool Transport::valid(ito_lt_transport request)
{
    // In 2.0.16 INT_MAX survives settings_pack but becomes INT_MAX - 1 in
    // the bandwidth channel. No approximation of a host grant is accepted.
    return equal(request, {}) || (request.connections > 0
        && request.connections <= ReceiveLimits::connections
        && request.download > 0 && request.download < INT32_MAX
        && request.upload > 0 && request.upload < INT32_MAX);
}

void Transport::initialize(lt::session& backend)
{
    backend.apply_settings(envelope({}));
    backend.set_ip_filter(network::closed_filter());
    lt::port_filter ports;
    ports.add_rule(0, UINT16_MAX, lt::port_filter::blocked);
    backend.set_port_filter(ports);
    backend.set_peer_class_filter(classes());
    backend.set_peer_class_type_filter({});
    auto limits = backend.get_peer_class(global);
    if (limits.connection_limit_factor != 100 || limits.upload_limit != 1 || limits.download_limit != 1) {
        // A repeated setting skips its callback, and set_peer_class alone
        // rounds 1..9 up to 10. Force both callbacks with TCP disabled.
        limits.connection_limit_factor = 100;
        backend.set_peer_class(global, limits);
        sp reset;
        reset.set_int(sp::upload_rate_limit, 2);
        reset.set_int(sp::download_rate_limit, 2);
        backend.apply_settings(reset);
        backend.apply_settings(envelope({}));
    }
    // Fence all preceding changes, even when the next request is a close.
    if (backend.get_settings().get_bool(sp::enable_outgoing_tcp))
        throw std::runtime_error("outgoing TCP remained enabled");
}

ito_lt_transport Transport::read(lt::session& backend, lt::torrent_handle const& handle,
                                  bool opening, ito_lt_route* result) const
{
    auto const actual = backend.get_settings();
    auto const ingress = roster_.listener();
    auto const listener = tracker::binding(ingress);
    bool const enabled = actual.get_bool(sp::enable_outgoing_tcp) || listener.port;
    int const count = actual.get_int(sp::connections_limit);
    auto const channel = backend.get_peer_class(global);
    if (!network::isolated(actual, proxy_port_ != 0, listener.utp) || !tracker::proxy::matches(actual, proxy_port_)
        || !listener.matches(actual) || !tracker::listener::assigned(backend, ingress)
        || (listener.port && actual.get_bool(sp::enable_outgoing_tcp) != bool(ingress.flags & 2)) || !actual.get_str(sp::outgoing_interfaces).empty()
        || actual.get_int(sp::in_enc_policy) != sp::pe_disabled || actual.get_int(sp::out_enc_policy) != sp::pe_disabled
        || actual.get_int(sp::connections_slack) || actual.get_int(sp::max_peer_recv_buffer_size) != ReceiveLimits::bytes
        || count < 1 || count > ReceiveLimits::connections || channel.connection_limit_factor != 100
        || channel.upload_limit != actual.get_int(sp::upload_rate_limit) || channel.upload_limit < 1
        || channel.download_limit != actual.get_int(sp::download_rate_limit) || channel.download_limit < 1
        || backend.get_peer_class_filter().export_filter() != classes().export_filter()
        || !(backend.get_peer_class_type_filter() == lt::peer_class_type_filter{})
        || !isolated(handle, opening || enabled, !roster_.empty(), protocols_ != 0 || listener.port))
        throw std::runtime_error("unverified transport");
    if (roster_.empty()) {
        if (backend.get_ip_filter().export_filter() != network::closed_filter().export_filter())
            throw std::runtime_error("unexpected address grant");
        network::verify_empty_transport(backend);
    } else {
        if (!enabled || (!protocols_ && !listener.port)) throw std::runtime_error("stale tracker roster");
        ito_lt_route observation{};
        observation.transport.connections = uint32_t(count);
        roster_.inspect(backend, handle, observation, proxy_port_);
        if (result) *result = observation;
    }
    if (!enabled) {
        if (count != 1 || channel.upload_limit != 1 || channel.download_limit != 1)
            throw std::runtime_error("disabled transport retained a budget");
        return {};
    }
    return {static_cast<uint32_t>(count), static_cast<uint32_t>(channel.download_limit),
            static_cast<uint32_t>(channel.upload_limit)};
}

uint32_t Transport::configure(lt::session& backend, lt::torrent_handle const& handle,
                              ito_lt_transport request, uint16_t proxy, ito_lt_listener listener) noexcept
try {
    if (!valid(request)) return ITO_LT_INVALID;
    if (request.connections) {
        if (!equal(read(backend, handle, true), approved_)) throw std::runtime_error("transport changed");
        proxy_port_ = proxy;
        if (!tracker::listener::assigned(backend, listener)) throw std::runtime_error("unbound interface");
        roster_.listen(listener);
        backend.apply_settings(envelope(request, proxy, listener));
        if (listener.port) {
            tracker::binding(listener).verify(backend);
            roster_.install(backend);
        }
    } else {
        proxy_port_ = 0;
        initialize(backend);
    }
    if (!equal(read(backend, handle), request)) throw std::runtime_error("inexact transport");
    approved_ = request;
    return ITO_LT_OK;
} catch (...) {
    withdraw(backend);
    return ITO_LT_FAILED;
}

uint32_t Transport::inspect(lt::session& backend, lt::torrent_handle const& handle,
                            ito_lt_transport& actual) const noexcept
try {
    auto const observed = read(backend, handle);
    if (!equal(observed, approved_)) return ITO_LT_FAILED;
    actual = observed;
    return ITO_LT_OK;
} catch (...) {
    return ITO_LT_FAILED;
}

bool Transport::observe(lt::session& backend, lt::torrent_handle const& handle,
                        ito_lt_route& result) const
{
    ito_lt_route observed{};
    auto const actual = read(backend, handle, false, &observed);
    if (!equal(actual, approved_)) return false;
    observed.transport = actual;
    observed.protocols = protocols_;
    observed.proxy_port = proxy_port_;
    result = observed;
    return true;
}
}

extern "C" uint32_t ito_lt_torrent_configure_transport(uint64_t session, uint32_t connections,
    uint32_t download, uint32_t upload) noexcept
try {
    using namespace ito::native::torrent;
    ito_lt_transport const request{connections, download, upload};
    if (!Transport::valid(request)) return ITO_LT_INVALID;
    return torrents().call(session, [&](Owner& owner) { return owner.configure_transport(request); });
} catch (...) {
    return ITO_LT_FAILED;
}

extern "C" uint32_t ito_lt_torrent_inspect_transport(uint64_t session, ito_lt_transport* actual) noexcept
try {
    using namespace ito::native::torrent;
    if (!ito::native::aligned(actual)) return ITO_LT_INVALID;
    return torrents().call(session, [&](Owner& owner) { return owner.inspect_transport(*actual); });
} catch (...) {
    return ITO_LT_FAILED;
}
