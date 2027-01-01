// Reuse must fail against each live owner and succeed on the same endpoint
// after withdrawal. A reserved port or a failed socket option proves nothing.
#pragma once

#include "../../../cpp/discovery/session.hpp"
#include "../../../cpp/torrent/loopback/port.hpp"
#include <boost/asio/socket_base.hpp>
#include <windows.h>
#include <charconv>
#include <cstdint>
#include <memory>
#include <stdexcept>
#include <string>
#include <string_view>

namespace contract::listener_test::exclusive {
enum class Owner { live, closed };

template<class Socket>
void probe(lt::io_context& io, typename Socket::endpoint_type const& endpoint,
           Owner owner, char const* protocol)
{
    Socket contender(io, endpoint.protocol());
    boost::asio::socket_base::reuse_address reuse(true);
    contender.set_option(reuse);
    boost::asio::socket_base::reuse_address actual;
    contender.get_option(actual);
    if (!actual.value()) throw std::runtime_error("contender lacks SO_REUSEADDR");
    lt::error_code error;
    contender.bind(endpoint, error);
    if (owner == Owner::live && ito::native::torrent::loopback::port_busy(error)) return;
    if (error) throw boost::system::system_error(error, protocol);
    if (owner == Owner::live)
        throw std::runtime_error(std::string(protocol) + " listener did not exclude reuse");
    if (contender.local_endpoint() != endpoint)
        throw std::runtime_error(std::string(protocol) + " rebound a different endpoint");
}

inline void transfer(lt::io_context& io, lt::address const& local, uint16_t port, Owner owner)
{
    probe<lt::tcp::acceptor>(io, {local, port}, owner, "TCP");
    probe<lt::udp::socket>(io, {local, port}, owner, "uTP");
}

// A normal test exit must never count as a child that completed the bind checks.
constexpr int checked = 23;

inline int contender(std::string_view family, std::string_view role,
                     std::string_view phase, std::string_view number)
{
    uint16_t port = 0;
    auto const end = number.data() + number.size();
    auto const parsed = std::from_chars(number.data(), end, port);
    if (parsed.ec != std::errc{} || parsed.ptr != end || port < 1024
        || (family != "4" && family != "6") || (phase != "live" && phase != "closed"))
        return 1;
    lt::io_context io;
    lt::address const local = family == "4" ? lt::address(lt::address_v4::loopback())
                                            : lt::address(lt::address_v6::loopback());
    auto const owner = phase == "live" ? Owner::live : Owner::closed;
    if (role == "transfer") transfer(io, local, port, owner);
    else if (role == "dht") probe<lt::udp::socket>(io, {local, port}, owner, "DHT");
    else return 1;
    return checked;
}

// The parent keeps the owner in the tested state until this one child exits.
// Launch under the same account with no inherited handles, including sockets.
inline void separate_process(lt::address const& local, uint16_t port, Owner owner, wchar_t const* role)
{
    wchar_t path[32768];
    auto const length = ::GetModuleFileNameW(nullptr, path, 32768);
    if (!length || length >= 32768) throw std::runtime_error("missing contender executable");
    std::wstring command = local.is_v4() ? L"transport 4 " : L"transport 6 ";
    command += role;
    command += owner == Owner::live ? L" live " : L" closed ";
    command += std::to_wstring(port);
    STARTUPINFOW startup{};
    startup.cb = sizeof(startup);
    PROCESS_INFORMATION handles{};
    if (!::CreateProcessW(path, command.data(), nullptr, nullptr, FALSE, 0,
            nullptr, nullptr, &startup, &handles))
        throw std::runtime_error("cannot start port contender");
    using Handle = std::unique_ptr<void, decltype(&::CloseHandle)>;
    Handle process(handles.hProcess, &::CloseHandle);
    Handle thread(handles.hThread, &::CloseHandle);
    if (::WaitForSingleObject(process.get(), 5000) != WAIT_OBJECT_0) {
        ::TerminateProcess(process.get(), 1);
        ::WaitForSingleObject(process.get(), 5000);
        throw std::runtime_error("port contender did not exit");
    }
    DWORD result = 0;
    if (!::GetExitCodeProcess(process.get(), &result) || result != checked)
        throw std::runtime_error("same-user process failed the exclusive port check");
}

inline uint16_t observed_port(ito::native::discovery::Session& session)
{
    ito_dht_status status{};
    if (session.status(status) != ITO_LT_OK || !status.running || status.mode != ITO_DHT_READ_ONLY || status.lost
        || status.sent || status.dropped || status.port < 1024 || status.port > UINT16_MAX)
        throw std::runtime_error("expected an idle read-only DHT listener");
    return static_cast<uint16_t>(status.port);
}

inline void discovery(lt::io_context& io, lt::address const& local, uint16_t transfer_port)
{
    uint16_t port = 0;
    {
        // The internal owner accepts a test-only loopback address. Its closed
        // settings clear bootstrap defaults, and the explicit node list is empty.
        ito::native::discovery::Session session(ITO_DHT_READ_ONLY, local, {});
        port = observed_port(session);
        if (port == transfer_port) throw std::runtime_error("DHT shared the uTP endpoint");
        probe<lt::udp::socket>(io, {local, port}, Owner::live, "DHT");
        separate_process(local, port, Owner::live, L"dht");
        if (observed_port(session) != port) throw std::runtime_error("DHT listener moved");
    }
    probe<lt::udp::socket>(io, {local, port}, Owner::closed, "DHT");
    separate_process(local, port, Owner::closed, L"dht");
}

template<class Close>
void verify(lt::session& backend, uint16_t port, Close close)
{
    using sp = lt::settings_pack;
    auto const settings = backend.get_settings();
    if (!port || !backend.is_listening() || backend.listen_port() != port
        || !settings.get_bool(sp::enable_incoming_tcp) || !settings.get_bool(sp::enable_incoming_utp))
        throw std::runtime_error("expected active TCP and uTP listeners");
    lt::io_context io;
    lt::address const loopback[] = {lt::address_v4::loopback(), lt::address_v6::loopback()};
    for (auto const& local : loopback) {
        transfer(io, local, port, Owner::live);
        separate_process(local, port, Owner::live, L"transfer");
        discovery(io, local, port);
    }
    close();
    for (auto const& local : loopback) {
        transfer(io, local, port, Owner::closed);
        separate_process(local, port, Owner::closed, L"transfer");
    }
}
}
