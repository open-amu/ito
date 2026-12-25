// A scriptable KRPC node. Only answers the local session's expected
// transaction and checks every byte that determines announce identity.
#pragma once

#include <libtorrent/bencode.hpp>
#include <libtorrent/session.hpp>
#ifdef _WIN32
#include <winsock2.h>
#else
#include <poll.h>
#endif
#include <array>
#include <stdexcept>

namespace ito::discovery {
namespace lt = libtorrent;

inline void require(bool condition, char const* issue)
{
    if (!condition) throw std::runtime_error(issue);
}

class Node {
    lt::udp::socket socket_;
    uint16_t sender_ = 0;

    bool readable(int timeout)
    {
#ifdef _WIN32
        WSAPOLLFD fd{socket_.native_handle(), POLLRDNORM, 0};
        int const count = ::WSAPoll(&fd, 1, timeout);
#else
        pollfd fd{socket_.native_handle(), POLLIN, 0};
        int const count = ::poll(&fd, 1, timeout);
#endif
        require(count >= 0 && (!count || fd.revents == fd.events), "KRPC observer failed");
        return count != 0;
    }

public:
    explicit Node(lt::io_context& io, lt::address const& local)
        : socket_(io, {local, 0}) {}

    lt::udp::endpoint endpoint() const { return socket_.local_endpoint(); }
    uint16_t source_port() const { return sender_; }
    void quiet() { require(!readable(0), "unexpected discovery datagram"); }

    bool reply(char const* query, lt::sha1_hash const* topic = nullptr, int port = 0)
    {
        require(readable(3000), "no expected KRPC datagram");
        std::array<char, 1501> buffer{};
        lt::udp::endpoint from;
        auto const size = socket_.receive_from(boost::asio::buffer(buffer), from);
        require(from.address() == endpoint().address() && size < buffer.size(), "unexpected sender");
        if (!sender_) sender_ = from.port();
        require(sender_ && from.port() == sender_, "sender changed");
        lt::error_code error;
        auto const msg = lt::bdecode({buffer.data(), static_cast<int>(size)}, error, nullptr, 8, 128);
        require(!error && msg.type() == lt::bdecode_node::dict_t, "invalid KRPC message");
        auto const args = msg.dict_find_dict("a");
        require(msg.dict_find_string_value("y") == "q" && msg.dict_find_string_value("q") == query
                    && args && args.dict_find_string_value("id").size() == 20, "unexpected KRPC query");
        if (topic) {
            require(args.dict_find_string_value("info_hash") == topic->to_string(), "wrong topic");
        }
        if (port) {
            require(args.dict_find_int_value("port") == port && !args.dict_find("implied_port")
                        && args.dict_find_string_value("token") == "issued", "wrong announce");
        }
        lt::entry response;
        response["y"] = "r";
        response["t"] = std::string(msg.dict_find_string_value("t"));
        auto& payload = response["r"];
        payload["id"] = std::string(20, 'N');
        payload["token"] = "issued";
        payload["nodes"] = "";
        if (topic && !port)
            payload["values"].list().emplace_back(std::string("\x7f\x00\x00\x01\x40\x01", 6));
        std::vector<char> packet;
        lt::bencode(std::back_inserter(packet), response);
        socket_.send_to(boost::asio::buffer(packet), from);
        return bool(args.dict_find_list("want"));
    }
};
}
