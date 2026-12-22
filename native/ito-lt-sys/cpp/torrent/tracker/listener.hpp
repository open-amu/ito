// A transfer may listen on one exact IPv4 address and optionally one IPv6
// address at the same port. Never substitute an interface or a free port.
#pragma once

#include "../../session/public.hpp"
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
        if (!port) return !address && !utp && !dual();
        bool const local = address >> 24 == 10 || address >> 20 == 0xac1 || address >> 16 == 0xc0a8;
        return port >= 1024 && (local || network::public_endpoint(address, port))
            && (!dual() || global_v6());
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

    bool dual() const { return ipv6 != decltype(ipv6){}; }

    // Mirror the global unicast exceptions in ito-domain's address registry.
    // No mapped, translated or scoped address is a second interface.
    bool global_v6() const
    {
        auto const prefix = uint32_t(ipv6[0]) << 24 | uint32_t(ipv6[1]) << 16
            | uint32_t(ipv6[2]) << 8 | ipv6[3];
        if (prefix >> 29 != 1 || prefix >> 16 == 0x2002 || prefix == 0x20010db8
            || prefix >> 12 == 0x3fff0) return false;
        if (prefix >> 9 != 0x20010000u >> 9) return true;
        if (prefix == 0x20010001)
            return std::all_of(ipv6.begin() + 4, ipv6.end() - 1, [](uint8_t b) { return !b; })
                && ipv6.back() >= 1 && ipv6.back() <= 3;
        return prefix == 0x20010003 || (prefix == 0x20010004 && ipv6[4] == 1 && ipv6[5] == 0x12)
            || prefix >> 4 == 0x2001002 || prefix >> 4 == 0x2001003;
    }

    std::string interfaces() const
    {
        if (!port) return {};
        auto const suffix = ":" + std::to_string(port);
        auto result = lt::address_v4(address).to_string() + suffix;
        if (dual()) result += ",[" + lt::address_v6(ipv6).to_string() + "]" + suffix;
        return result;
    }
};
}
