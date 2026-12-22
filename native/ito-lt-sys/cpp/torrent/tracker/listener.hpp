// A transfer may listen on either family or both with one exact
// address at the same port. Never substitute an interface or a free port.
#pragma once

#include "../../session/endpoint.hpp"
#include "listener/sockets.hpp"
#include <libtorrent/session.hpp>
#include <algorithm>
#include <array>
#include <cstdint>
#include <future>
#include <stdexcept>
#include <string>

namespace ito::native::torrent::tracker {
struct Listener {
    uint32_t address = 0;
    uint16_t port = 0;
    bool utp = false;
    std::array<uint8_t, 16> ipv6{};

    bool valid() const
    {
        if (!port) return !address && !utp && !has_v6();
        bool const valid_v4 = address ? network::private_ip(address) || network::public_endpoint(address, port) : has_v6();
        return port >= 1024 && valid_v4 && (!has_v6() || network::public_endpoint(lt::address_v6(ipv6), port));
    }

    void configure(lt::settings_pack& settings) const
    {
        if (!valid() || (port && settings.get_int(sp::proxy_type) != sp::none))
            throw std::invalid_argument("invalid listener");
        settings.set_str(sp::listen_interfaces, interfaces());
        settings.set_bool(sp::enable_incoming_tcp, port != 0);
        settings.set_bool(sp::enable_incoming_utp, utp);
        settings.set_bool(sp::enable_outgoing_utp, utp);
        settings.set_int(sp::max_retry_port_bind, 0);
        settings.set_bool(sp::listen_system_port_fallback, false);
    }

    bool matches(lt::settings_pack const& actual) const
    {
        return valid() && (!port || actual.get_int(sp::proxy_type) == sp::none)
            && actual.get_str(sp::listen_interfaces) == interfaces()
            && actual.get_bool(sp::enable_incoming_tcp) == (port != 0)
            && actual.get_bool(sp::enable_incoming_utp) == utp
            && actual.get_bool(sp::enable_outgoing_utp) == utp
            && !actual.get_int(sp::max_retry_port_bind)
            && !actual.get_bool(sp::listen_system_port_fallback)
            && !actual.get_bool(sp::enable_ip_notifier)
            && !actual.get_bool(sp::enable_dht) && !actual.get_bool(sp::enable_lsd)
            && !actual.get_bool(sp::enable_upnp) && !actual.get_bool(sp::enable_natpmp);
    }

    // Only the libtorrent thread may inspect the live acceptors.
    bool matches(lt::aux::session_impl& session) const
    {
        return valid() && listener::sockets(session, lt::address_v4(address), lt::address_v6(ipv6), port);
    }

    // For callers outside the session thread. Apply and readback use the
    // same ordering fence, including the transition to zero listeners.
    void verify(lt::session& backend) const
    {
        if (!matches(backend.get_settings()) || backend.is_listening() != (port != 0)
            || backend.listen_port() != port || backend.ssl_listen_port() || backend.is_dht_running())
            throw std::runtime_error("unverified listener settings");
        std::packaged_task<bool()> inspect([expected = *this, session = backend.native_handle()] {
            return session && expected.matches(*session);
        });
        auto result = inspect.get_future();
        lt::post(backend.get_context(), [task = std::move(inspect)]() mutable { task(); });
        if (!result.get()) throw std::runtime_error("unverified listener sockets");
    }

private:
    using sp = lt::settings_pack;

    bool has_v6() const { return ipv6 != decltype(ipv6){}; }

    std::string interfaces() const
    {
        if (!port) return {};
        auto const suffix = ":" + std::to_string(port);
        std::string result;
        if (address) result = lt::address_v4(address).to_string() + suffix;
        if (has_v6()) {
            if (address) result += ",";
            result += "[" + lt::address_v6(ipv6).to_string() + "]" + suffix;
        }
        return result;
    }
};
}
