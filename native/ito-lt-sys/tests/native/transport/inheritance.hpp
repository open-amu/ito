// Executing another program must not extend any network grant.
#pragma once

#include <boost/asio/io_context.hpp>
#include <boost/asio/ip/tcp.hpp>
#include <boost/asio/ip/udp.hpp>
#include <iostream>
#include <stdexcept>
#ifdef _WIN32
#include <windows.h>
#include <cstdint>
#include <memory>
#include <string>
#else
#include <fcntl.h>
#endif

namespace contract::inheritance {
using boost::asio::ip::tcp;
using boost::asio::ip::udp;
#ifdef _WIN32
using Handle = std::unique_ptr<void, decltype(&::CloseHandle)>;

inline bool inheritable(SOCKET socket)
{
    DWORD flags = 0;
    if (!::GetHandleInformation(reinterpret_cast<HANDLE>(socket), &flags))
        throw std::runtime_error("socket handle unavailable");
    return (flags & HANDLE_FLAG_INHERIT) != 0;
}

inline int wait_for_parent(char const* argument)
{
    HANDLE const event = reinterpret_cast<HANDLE>(std::stoull(argument));
    return ::WaitForSingleObject(event, 15000) == WAIT_OBJECT_0 ? 0 : 1;
}

#else
inline bool inheritable(int socket)
{
    int const flags = ::fcntl(socket, F_GETFD);
    if (flags < 0) throw std::runtime_error("socket descriptor flags unavailable");
    return (flags & FD_CLOEXEC) == 0;
}
#endif

inline void network_sockets_stay_with_the_parent()
{
    boost::asio::io_context io;
    auto const local = boost::asio::ip::address_v4::loopback();
    tcp::acceptor listener(io, {local, 0}, false);
    udp::socket datagram(io, {local, 0});
#ifdef _WIN32
    auto const tcp_bind = listener.local_endpoint();
    auto const udp_bind = datagram.local_endpoint();
#endif

    // Keep TIME_WAIT on a separate port. Exercise both accept paths.
    tcp::acceptor server(io, {local, 0}, false);
    tcp::socket first(io);
    first.connect(server.local_endpoint());
    auto synchronous = server.accept();
    tcp::socket second(io), asynchronous(io);
    server.async_accept(asynchronous, [](boost::system::error_code error) {
        if (error) throw std::runtime_error("asynchronous accept failed");
    });
    second.connect(server.local_endpoint());
    io.run();
    bool const listens = inheritable(listener.native_handle());
    bool const sends = inheritable(datagram.native_handle());
    bool const connects = inheritable(second.native_handle());
    bool const accepts = inheritable(synchronous.native_handle());
    bool const completes = inheritable(asynchronous.native_handle());

#ifdef _WIN32
    // The inherited event holds the child alive until the parent's sockets are released.
    SECURITY_ATTRIBUTES security{sizeof(SECURITY_ATTRIBUTES), nullptr, TRUE};
    Handle event(::CreateEventW(&security, TRUE, FALSE, nullptr), &::CloseHandle);
    wchar_t path[32768];
    auto const length = ::GetModuleFileNameW(nullptr, path, 32768);
    if (!event || !length || length >= 32768) throw std::runtime_error("child setup failed");
    std::wstring command = L"transport " + std::to_wstring(reinterpret_cast<uintptr_t>(event.get()));
    STARTUPINFOW startup{};
    startup.cb = sizeof(startup);
    PROCESS_INFORMATION handles{};
    if (!::CreateProcessW(path, command.data(), nullptr, nullptr, TRUE, 0,
            nullptr, nullptr, &startup, &handles))
        throw std::runtime_error("child creation failed");
    Handle process(handles.hProcess, &::CloseHandle);
    Handle thread(handles.hThread, &::CloseHandle);
    listener.close();
    datagram.close();
    asynchronous.close();
    boost::system::error_code tcp_error, udp_error;
    listener.open(tcp::v4());
    listener.bind(tcp_bind, tcp_error);
    datagram.open(udp::v4());
    datagram.bind(udp_bind, udp_error);

    // A surviving copy of the accepted socket would delay EOF until child exit.
    DWORD const timeout = 3000;
    char byte{};
    auto const socket = second.native_handle();
    bool const eof = ::setsockopt(socket, SOL_SOCKET, SO_RCVTIMEO,
        reinterpret_cast<char const*>(&timeout), sizeof(timeout)) == 0
        && ::recv(socket, &byte, 1, 0) == 0;
    bool const alive = ::WaitForSingleObject(process.get(), 0) == WAIT_TIMEOUT;
    DWORD result = 1;
    if (!::SetEvent(event.get()) || ::WaitForSingleObject(process.get(), 15000) != WAIT_OBJECT_0
        || !::GetExitCodeProcess(process.get(), &result) || result || !alive)
        throw std::runtime_error("child did not inherit the control event");
    if (listens || sends || connects || accepts || completes || tcp_error || udp_error || !eof) {
        std::cerr << "inheritable listener=" << listens << " udp=" << sends
                  << " client=" << connects << " accept=" << accepts << " AcceptEx=" << completes
                  << " TCP rebound=" << !tcp_error << " UDP rebound=" << !udp_error
                  << " EOF=" << eof << '\n';
        throw std::runtime_error("child could retain a network socket");
    }
#else
    // Also usable where spawning a child is unavailable. The Linux WAN
    // contract separately exercises exec while a real connection is open.
    if (listens || sends || connects || accepts || completes) {
        std::cerr << "inheritable listener=" << listens << " udp=" << sends
                  << " client=" << connects << " accept=" << accepts
                  << " async_accept=" << completes << '\n';
        throw std::runtime_error("socket missing FD_CLOEXEC");
    }
#endif
}
}
