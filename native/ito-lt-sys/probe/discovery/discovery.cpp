// Exercise the actual session API, using only local KRPC fixtures.
// The independent transfer listener stays open across discovery restarts.
#include "denial.hpp"
#include <iostream>

namespace ito::discovery {
void exercise(Node& node, uint16_t port)
{
    auto const local_ip = node.endpoint().address();
    auto params = local(false);
    params.dht_state.nodes.push_back(node.endpoint());
    params.ip_filter.add_rule(local_ip, local_ip, 0);
    lt::session session(std::move(params));
    open(session, {&node});
    node.reply("get_peers");
    wait<lt::dht_bootstrap_alert>(session, [](auto const&) {});
    require(port != node.source_port(), "ambiguous announce port");
    listener(session, node);

    lt::sha1_hash const topic(std::string(20, 'T'));
    session.dht_get_peers(topic);
    node.reply("get_peers", &topic);
    wait<lt::dht_get_peers_reply_alert>(session, [&](auto const& reply) {
        auto const peers = reply.peers();
        require(reply.info_hash == topic && peers.size() == 1
                    && peers.front() == lt::tcp::endpoint(local_ip, 16385), "wrong discovery result");
    });
    session.dht_announce(topic, port);
    node.reply("get_peers", &topic);
    node.reply("announce_peer", &topic, port);
    revoke(session, node, topic, port);
    auto const counts = read(session);
    require(counts.sent == 4 && counts.dropped == 5, "unexpected DHT traffic");
    std::cout << "PASS: discovery_udp=" << node.source_port()
              << " incidental_tcp=" << session.listen_port() << " transfer_tcp=" << port
              << " sent=" << counts.sent << " dropped=" << counts.dropped << std::endl;
    close(session);
}

void control()
{
    // The pinned implementation sends a direct request despite both
    // session filters. Keep a separate loopback-only cap even here.
    lt::io_context io;
    Node node(io, lt::make_address("127.0.0.1"));
    lt::session session(local(false));
    open(session, {});
    lt::entry ping;
    ping["q"] = "ping";
    session.dht_direct_request(node.endpoint(), ping);
    node.reply("ping");
    listener(session, node);
    auto const counts = read(session);
    require(counts.sent == 1 && !counts.dropped, "unexpected filter control");
    close(session);
    node.quiet();
    std::cout << "PASS: upstream session filters alone delivered one denied loopback ping\n";
}

void measure()
{
    auto const local_ip = lt::make_address("127.0.0.1");
    lt::io_context io;
    lt::session transfer(local(true));
    auto const port = transfer.listen_port();
    require(port && !transfer.is_dht_running(), "missing transfer listener");
    for (int cycle = 0; cycle < 2; ++cycle) {
        Node node(io, local_ip);
        exercise(node, port);
        node.quiet();
        lt::udp::socket released(io, {local_ip, node.source_port()});
        require(transfer.listen_port() == port && !transfer.is_dht_running(), "transfer changed");
        lt::tcp::socket proof(io);
        proof.connect({local_ip, port});
    }
    dual(true);
    dual(false);
    std::cout << "PASS: dual-stack bootstrap sent=4 denied=4, revoked destinations silent\n";
}
}

int main()
{
    try {
#ifdef ITO_DISCOVERY_CONTROL
        ito::discovery::control();
#else
        ito::discovery::measure();
#endif
    } catch (libtorrent::system_error const& error) {
        std::cerr << "FAIL: isolated socket error " << error.code().value() << '\n';
        return 1;
    } catch (std::exception const& error) {
        std::cerr << "FAIL: " << error.what() << '\n';
        return 1;
    }
}
