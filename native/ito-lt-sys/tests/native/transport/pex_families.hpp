// IPv4 and IPv6 hints share one sender budget and one bounded page.
// Test both wire layouts without connecting to any endpoint.
#pragma once

#include "pex.hpp"
#include "../../../cpp/torrent/transport.hpp"

namespace contract::torrent::exchange {
inline std::string mixed(unsigned ipv4, unsigned ipv6)
{
    auto frame = additions(1024, ipv4);
    frame.pop_back();
    frame += "6:added6" + std::to_string(ipv6 * 18) + ":";
    auto const address = lt::make_address("2001:4860::abcd").to_v6().to_bytes();
    for (unsigned i = 0; i < ipv6; ++i) {
        frame.append(reinterpret_cast<char const*>(address.data()), address.size());
        frame.push_back('\x04');
        frame.push_back(char(i));
    }
    return frame + "8:added6.f" + std::to_string(ipv6) + ":" + std::string(ipv6, '\x10') + "e";
}

inline void outbound_ipv6_follows_the_grant_across_roster_and_pex()
{
    using ito::native::network::encode;
    ito::native::torrent::Transport route;
    route.protocols(128 | 1 | 2 | 16);
    auto& roster = route.roster();
    auto& pex = *route.pex();
    auto const v4 = lt::make_address("11.0.0.2");
    auto const v6 = lt::make_address("2001:4860::2");
    ito_lt_endpoint const batch[]{encode(v4, 1024), encode(v6, 1024)};
    verify(roster.append(2, batch, 2) == ITO_LT_INVALID && roster.empty(),
           "listener-free IPv6 widened the UDP tracker");
    verify(roster.append(1, batch, 2) == ITO_LT_OK
           && roster.origin({v4, 1024}) == 1 && roster.origin({v6, 1024}) == 1,
           "outbound IPv6 lost an authorized family");
    Pex::Endpoint const peer(v6, 1024);
    pex.replace({&peer, 1});
    auto const ticket = pex.ticket(peer);
    auto const two = mixed(1, 1);
    ito_pex_page page{};
    Pex::Clock::time_point const now{};
    verify(ticket && pex.receive(ticket, peer, two, now) && pex.poll(page)
           && page.count == 2 && page.peers[1].family == 6
           && pex.receive(ticket, peer, two, now + 60s),
           "outbound IPv6 sender or suggestion rejected");
    roster.clear();
    route.protocols(1 | 16);
    verify(!pex.receive(ticket, peer, two, now + 120s) && pex.poll(page) && page.count == 0
           && roster.append(1, batch, 2) == ITO_LT_INVALID && roster.empty(),
           "a withdrawn address family survived on the old roster or PEX page");
    route.protocols(128 | 16);
    pex.replace({&peer, 1});
    verify(pex.ticket(peer) && pex.ticket(peer) != ticket && !pex.receive(ticket, peer, two, now + 120s),
           "old PEX ticket revived under a new IPv6 grant");
}

inline void families_are_gated_by_the_current_grant()
{
    Sender sender;
    ito_pex_page page{};
    auto const two = mixed(1, 1);
    auto const v6 = lt::make_address("2001:4860::abcd");
    sender.authorize();
    verify(sender.publish(two) && sender.pex.poll(page) && page.count == 1 && page.peers[0].family == 4,
           "IPv4-only grant leaked an IPv6 hint");
    sender.authorize(dual_listener());
    verify(sender.publish(two) && sender.pex.poll(page) && page.count == 2
           && page.peers[0].family == 4 && page.peers[1].family == 6
           && ito::native::network::decode(page.peers[1]) == v6 && page.peers[1].port == 1024,
           "dual-stack source lost a family, address or port");
    sender.now += 60s;
    verify(sender.publish(two), "start pending dual-stack page");
    auto const retired = sender.ticket;
    auto const previous = sender.origin;
    auto grant = dual_listener();
    grant.address = 0;
    sender.origin = {lt::make_address("2001:4860::bb"), 1024};
    sender.authorize(grant);
    verify(!sender.pex.receive(retired, previous, two, sender.now)
           && sender.pex.poll(page) && page.count == 0, "old address family survived reconfiguration");
    verify(sender.publish(two) && sender.pex.poll(page) && page.count == 1
           && ito::native::network::decode(page.peers[0]) == v6,
           "IPv6-only source granted IPv4 or lost IPv6");
    auto const ticket = sender.ticket;
    sender.pex.replace({});
    sender.pex.replace({&sender.origin, 1});
    auto const replacement = sender.pex.ticket(sender.origin);
    sender.now += 60s;
    verify(replacement && ticket != replacement
           && !sender.pex.receive(ticket, sender.origin, two, sender.now)
           && sender.pex.receive(replacement, sender.origin, two, sender.now),
           "rotation recycled IPv6 sender ticket");
    sender.pex.revoke();
    verify(!sender.pex.poll(page) && !sender.pex.ticket(sender.origin), "IPv6 survived withdrawal");
}

inline void both_families_share_one_frame_and_page_budget()
{
    Sender sender;
    sender.authorize(dual_listener());
    ito_pex_page page{};
    auto publish = [&](std::string const& frame) {
        sender.now += 60s;
        return sender.publish(frame);
    };
    auto malformed = mixed(1, 1);
    malformed.erase(malformed.size() - 2, 1);
    malformed[malformed.size() - 3] = '0';
    verify(!publish(malformed) && !publish(mixed(1, 50)) && !publish(mixed(50, 1))
           && sender.pex.poll(page) && !page.count, "partial page from invalid mixed frame");
    verify(publish(mixed(1, 49)) && publish(mixed(1, 49)) && sender.pex.poll(page)
           && page.count == 50 && page.peers[49].port == 1072, "wrong combined limit or duplicates");

    // The approved source, mapped addresses, privileged ports and
    // non-global addresses must not crowd out an independent valid peer.
    std::string contacts;
    auto append = [&](char const* text, uint16_t port) {
        auto const bytes = lt::make_address(text).to_v6().to_bytes();
        contacts.append(reinterpret_cast<char const*>(bytes.data()), bytes.size());
        contacts.push_back(char(port >> 8));
        contacts.push_back(char(port));
    };
    sender.origin = {lt::make_address("2001:4860::1"), 1024};
    sender.authorize(dual_listener());
    for (auto text : {"fe80::1", "2001:db8::1", "::ffff:11.0.0.1", "2001:4860::1", "fc00::1"})
        append(text, 1024);
    append("2001:4860::2", 1023);
    append("2001:4860::2", 65535);
    auto const frame = "d6:added6" + std::to_string(contacts.size()) + ":" + contacts + "e";
    verify(publish(frame) && sender.pex.poll(page) && page.count == 1
           && ito::native::network::decode(page.peers[0]) == lt::make_address("2001:4860::2")
           && page.peers[0].port == 65535, "unexpected IPv6-only suggestion");
}
}
