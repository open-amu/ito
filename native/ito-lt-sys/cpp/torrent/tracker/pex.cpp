// Disconnecting and reconnecting the same peer must not reset its rate
// budget. A stale connection can never contribute under a newer grant.
#include "pex.hpp"
#include "roster.hpp"
#include "../../session/public.hpp"
#include <libtorrent/bdecode.hpp>
#include <algorithm>
#include <stdexcept>

namespace ito::native::torrent::tracker {
namespace {
// Neither IPv6 endpoints nor flags leave this parser. Validate all framing
// before accepting even one v4 address. No unbounded intermediate vectors.
bool decode(lt::span<char const> frame, lt::string_view& added)
{
    if (frame.empty() || frame.size() > Pex::bytes) return false;
    lt::error_code error;
    auto const body = lt::bdecode(frame, error, nullptr, 2, 16);
    if (error || body.type() != lt::bdecode_node::dict_t
        || body.data_section().size() != frame.size()) return false;
    lt::string_view previous, dropped, added6, dropped6, flags, flags6;
    bool has_flags = false, has_flags6 = false;
    int const size = body.dict_size();
    if (!size || size > 6) return false;
    for (int i = 0; i < size; ++i) {
        auto const [key, value] = body.dict_at(i);
        if (key <= previous || value.type() != lt::bdecode_node::string_t) return false;
        previous = key;
        auto const bytes = value.string_value();
        if (key == "added") added = bytes;
        else if (key == "added.f") { has_flags = true; flags = bytes; }
        else if (key == "added6") added6 = bytes;
        else if (key == "added6.f") { has_flags6 = true; flags6 = bytes; }
        else if (key == "dropped") dropped = bytes;
        else if (key == "dropped6") dropped6 = bytes;
        else return false;
    }
    return added.size() % 6 == 0 && dropped.size() % 6 == 0
        && added6.size() % 18 == 0 && dropped6.size() % 18 == 0
        && added.size() / 6 + added6.size() / 18 <= Pex::changes
        && dropped.size() / 6 + dropped6.size() / 18 <= Pex::changes
        && (!has_flags || flags.size() == added.size() / 6)
        && (!has_flags6 || flags6.size() == added6.size() / 18);
}
}

void Pex::configure(bool enabled)
{
    std::lock_guard lock(mutex_);
    active_ = enabled ? std::make_shared<Grant>() : nullptr;
    sources_.clear();
    pending_ = {};
}

void Pex::revoke() noexcept
{
    configure(false);
}

bool Pex::enabled() const
{
    std::lock_guard lock(mutex_);
    return bool(active_);
}

void Pex::allow(ito_lt_endpoint const* peers, uint32_t count)
{
    std::lock_guard lock(mutex_);
    if (!active_) return;
    if (!peers || !count || count > maximum) throw std::logic_error("invalid PEX source count");
    auto next = sources_;
    for (uint32_t i = 0; i < count; ++i) {
        auto const peer = peers[i];
        if (!eligible(peer)) throw std::logic_error("invalid PEX source");
        next.try_emplace(Endpoint(lt::address_v4(peer.address), uint16_t(peer.port)));
        if (next.size() > maximum) throw std::logic_error("unbounded PEX sources");
    }
    sources_.swap(next);
}

bool Pex::authorized(Endpoint const& peer) const
{
    return bool(ticket(peer));
}

Pex::Ticket Pex::ticket(Endpoint const& peer) const
{
    std::lock_guard lock(mutex_);
    return sources_.count(peer) ? active_ : nullptr;
}

bool Pex::receive(Ticket const& grant, Endpoint const& from, lt::span<char const> frame,
                  Clock::time_point now)
{
    std::lock_guard lock(mutex_);
    if (!grant || grant != active_) return false;
    auto const sender = sources_.find(from);
    if (sender == sources_.end() || now < sender->second) return false;
    sender->second = now + std::chrono::minutes(1);
    lt::string_view added;
    if (!decode(frame, added)) return false;
    auto next = pending_;
    while (!added.empty()) {
        auto const* p = reinterpret_cast<unsigned char const*>(added.data());
        uint32_t const address = uint32_t(p[0]) << 24 | uint32_t(p[1]) << 16
            | uint32_t(p[2]) << 8 | p[3];
        uint16_t const port = uint16_t(p[4] << 8 | p[5]);
        added.remove_prefix(6);
        if (!network::public_endpoint(address, port)
            || sources_.count(Endpoint(lt::address_v4(address), port))) continue;
        auto const duplicate = [=](auto const& peer) {
            return peer.address == address && peer.port == port;
        };
        if (std::any_of(next.peers, next.peers + next.count, duplicate)) continue;
        if (next.count == ITO_PEX_PEERS) return false;
        next.peers[next.count++] = {address, port};
    }
    pending_ = next;
    return true;
}

bool Pex::poll(ito_pex_page& output)
{
    std::lock_guard lock(mutex_);
    if (!active_) return false;
    output = pending_;
    pending_ = {};
    return true;
}
}
