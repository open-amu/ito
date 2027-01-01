// Exercise BEP 11 admission without opening a socket. The separate Linux
// namespace fixture checks wire negotiation and proves no implicit dial.
#pragma once

#include "../torrent/fixture.hpp"
#include "endpoint.hpp"
#include "../../../cpp/torrent/tracker/pex.hpp"
#include <string_view>

namespace contract::torrent::exchange {
using ito::native::torrent::tracker::Pex;
using ito::native::torrent::tracker::PeerFamilies;
using namespace std::chrono_literals;
static_assert(sizeof(ito_pex_page) == 3076 && offsetof(ito_pex_page, peers) == 4);

inline std::string additions(unsigned first, unsigned count)
{
    std::string page = "d5:added" + std::to_string(6 * count) + ":";
    for (unsigned i = first; i < first + count; ++i) {
        page.append("\x0c\0\0\x01", 4);
        page.push_back(char(i >> 8));
        page.push_back(char(i));
    }
    return page + "7:added.f" + std::to_string(count) + ":" + std::string(count, '\0') + "e";
}

struct Sender {
    Pex pex;
    Pex::Endpoint origin{lt::address_v4(0x0b000001), 1024};
    Pex::Ticket ticket;
    Pex::Clock::time_point now{};

    void authorize(ito_lt_listener listener = {})
    {
        pex.configure(PeerFamilies::granted(listener));
        pex.replace({&origin, 1});
        ticket = pex.ticket(origin);
        verify(ticket && pex.families() == PeerFamilies::granted(listener)
               && pex.authorized(origin), "no source ticket");
    }
    bool publish(std::string const& message)
    {
        return pex.receive(ticket, origin, message, now);
    }
};

inline void grants()
{
    Sender sender;
    ito_pex_page pending{};
    auto const offer = additions(1024, 1);
    verify(!sender.pex.families().enabled() && !sender.publish(offer) && !sender.pex.poll(pending),
           "PEX message without a grant");
    sender.authorize();
    Pex::Endpoint const unapproved(sender.origin.address(), 1025);
    verify(!sender.pex.ticket(unapproved)
           && !sender.pex.receive(sender.ticket, unapproved, offer, sender.now),
           "unapproved source port");
    verify(sender.publish(offer), "first offer");
    sender.now += 59999ms;
    sender.pex.replace({&sender.origin, 1});
    verify(!sender.publish(offer), "rate bypass on reconnect");
    auto const evicted = sender.ticket;
    sender.pex.replace({});
    verify(!sender.pex.authorized(sender.origin), "evicted PEX origin");
    sender.pex.replace({&sender.origin, 1});
    sender.ticket = sender.pex.ticket(sender.origin);
    verify(sender.ticket && sender.ticket != evicted && !sender.publish(offer),
           "rotation recycled a ticket or bypassed the rate limit");
    sender.now += 1ms;
    verify(!sender.pex.receive(evicted, sender.origin, offer, sender.now), "late evicted sender");
    verify(sender.publish(offer) && sender.pex.poll(pending) && pending.count == 1
           && pending.peers[0].port == 1024
           && ito::native::network::decode(pending.peers[0]) == lt::address_v4(0x0c000001),
           "wrong rate boundary, duplicate or byte order");
    sender.now += 60s;
    verify(sender.publish(offer), "revocation setup");
    auto stale = sender.ticket;
    sender.pex.revoke();
    verify(!sender.pex.families().enabled() && !sender.pex.poll(pending) && !sender.pex.authorized(sender.origin),
           "retained grant");
    sender.authorize();
    verify(!sender.pex.receive(stale, sender.origin, offer, sender.now)
           && sender.pex.poll(pending) && !pending.count, "recycled grant");
}

inline void limits()
{
    Sender sender;
    sender.authorize();
    ito_pex_page page{};
    auto send = [&](unsigned first, unsigned count) {
        sender.now += 60s;
        return sender.publish(additions(first, count));
    };
    verify(!send(1024, 51) && send(1024, 50) && send(1074, 50) && !send(1124, 29)
           && send(1124, 28) && sender.pex.poll(page) && page.count == 128,
           "unbounded queue or early page limit");
    for (unsigned i = 0; i < page.count; ++i)
        verify(page.peers[i].port == 1024 + i, "reordered candidate");
    verify(sender.pex.poll(page) && !page.count, "double delivery");
    auto mixed = additions(1023, 4);
    auto const first = std::string_view("d5:added24:").size();
    mixed[first + 6] = '\x7f';
    mixed[first + 12] = '\x0a';
    sender.now += 60s;
    verify(sender.publish(mixed) && sender.pex.poll(page) && page.count == 1
           && page.peers[0].port == 1026, "private address or privileged port published");
    for (std::string const& bad : std::vector<std::string>{
             "de", "d5:added1:xe", "d5:added0:5:added0:e", "d5:added0:7:added.f1:xe",
             "d5:added6:foobar7:dropped1:xe", "d5:added6:foobar8:dropped61:xe",
             "d5:added6:foobar6:added61:xe", "d5:addedleee", additions(1024, 1) + "e",
             std::string(Pex::bytes + 1, 'd')}) {
        sender.now += 60s;
        verify(!sender.publish(bad) && sender.pex.poll(page) && !page.count,
               "malformed page published a prefix");
    }
}

inline void rotating_publishers_cannot_reset_the_one_minute_budget()
{
    Pex pex;
    pex.configure(PeerFamilies::granted({}));
    auto const message = additions(3030, 1);
    auto const first = Pex::Clock::time_point{};
    Pex::Endpoint from{lt::address_v4(0x0b000001), 1024};
    for (unsigned i = 0; i < 128; ++i) {
        from.port(uint16_t(1024 + i));
        pex.replace({&from, 1});
        verify(pex.receive(pex.ticket(from), from, message, first), "publisher denied too early");
    }
    from.port(2048);
    pex.replace({&from, 1});
    auto const permit = pex.ticket(from);
    verify(!pex.receive(permit, from, message, first + 59999ms)
           && pex.receive(permit, from, message, first + 60s), "unbounded or permanent cooldown");
}

inline void abi()
{
    auto const owner = open_session(128);
    ito_pex_page page{};
    page.count = 7;
    alignas(ito_pex_page) unsigned char storage[sizeof(ito_pex_page) + 1]{};
    verify(ito_lt_torrent_poll_pex(owner, nullptr) == ITO_LT_INVALID
           && ito_lt_torrent_poll_pex(owner, reinterpret_cast<ito_pex_page*>(storage + 1)) == ITO_LT_INVALID
           && ito_lt_torrent_poll_pex(owner, &page) == ITO_LT_INVALID && page.count == 7,
           "invalid PEX output");
    verify(ito_lt_torrent_close(owner) == ITO_LT_OK
           && ito_lt_torrent_poll_pex(owner, &page) == ITO_LT_STALE && page.count == 7,
           "stale PEX owner");
}
}
