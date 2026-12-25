// Compare the exact UDP implementation in the archive with a fresh socket
// from the same provider. Neither socket binds a port or sends a packet.
#include <libtorrent/udp_socket.hpp>
#include <boost/asio/ip/udp.hpp>
#include <cstddef>
#include <iostream>
#include <stdexcept>

namespace {
namespace lt = libtorrent;
using udp = boost::asio::ip::udp;

// The upstream option types only supply const data for set_option.
// get_option also needs writable storage and a checked reply length.
struct ReadOption
{
    int protocol;
    int option;
    int value = 0;

    int level(udp const&) const { return protocol; }
    int name(udp const&) const { return option; }
    int* data(udp const&) { return &value; }
    std::size_t size(udp const&) const { return sizeof(value); }
    void resize(udp const&, std::size_t bytes) const
    {
        if (bytes != sizeof(value)) throw std::runtime_error("invalid socket option size");
    }
};

template <class Socket>
int read_option(Socket& socket, int level, int name)
{
    ReadOption option{level, name};
    lt::error_code error;
    socket.get_option(option, error);
    if (error) throw std::runtime_error("socket option read failed");
    return option.value;
}

void open_exclusive(lt::udp_socket& socket, udp const& protocol)
{
    lt::error_code error;
    socket.open(protocol, error);
    if (error) throw std::runtime_error("libtorrent UDP open failed");
    if (!read_option(socket, SOL_SOCKET, SO_EXCLUSIVEADDRUSE))
        throw std::runtime_error("UDP address is not exclusive");
}

void check_protection()
{
    lt::io_context context;
    udp::socket reference(context, udp::v6());
    auto const expected = read_option(reference, IPPROTO_IPV6, IPV6_PROTECTION_LEVEL);
    lt::udp_socket socket(context, lt::aux::listen_socket_handle{});
    open_exclusive(socket, udp::v6());
    auto const actual = read_option(socket, IPPROTO_IPV6, IPV6_PROTECTION_LEVEL);
    if (actual != expected)
        throw std::runtime_error("libtorrent changed the default IPv6 protection level");
    socket.close();
    open_exclusive(socket, udp::v4());
    socket.close();
}
}

int main()
{
    try {
        check_protection();
        return 0;
    } catch (std::exception const& error) {
        std::cerr << error.what() << '\n';
        return 1;
    }
}
