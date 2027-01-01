// Disconnecting and reconnecting the same peer must not reset its rate
// budget. A stale connection can never contribute under a newer grant.
#include "pex.hpp"
#include "roster.hpp"
#include "../../session/endpoint.hpp"
#include <libtorrent/bdecode.hpp>
#include <algorithm>
#include <stdexcept>

namespace ito::native::torrent::tracker {
namespace {
// Validate the whole frame, including disabled families, before accepting
// any hint. The views borrow the input only for the synchronous receive call.
bool decode(lt::span<char const> frame, lt::string_view& added, lt::string_view& added6)
{
    if (frame.empty() || frame.size() > Pex::bytes) return false;
    lt::error_code error;
    auto const body = lt::bdecode(frame, error, nullptr, 2, 16);
    if (error || body.type() != lt::bdecode_node::dict_t
        || body.data_section().size() != frame.size()) return false;
    lt::string_view previous, dropped, dropped6, flags, flags6;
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

void Pex::configure(PeerFamilies families)
{
    std::lock_guard lock(mutex_);
    families_ = families;
    sources_.clear();
    cooldown_.clear();
    pending_ = {};
}

void Pex::revoke() noexcept
{
    configure({});
}

PeerFamilies Pex::families() const
{
    std::lock_guard lock(mutex_);
    return families_;
}

void Pex::replace(lt::span<Endpoint const> peers)
{
    std::lock_guard lock(mutex_);
    if (!families_.enabled()) return;
    if (peers.size() > maximum) throw std::logic_error("unbounded PEX sources");
    std::map<Endpoint, Ticket> next;
    for (auto const& peer : peers) {
        if (!families_.allows(peer.address().is_v6()) || !network::public_endpoint(peer.address(), peer.port()))
            throw std::logic_error("invalid PEX source");
        auto const retained = sources_.find(peer);
        next.emplace(peer, retained == sources_.end() ? std::make_shared<Grant>() : retained->second);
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
    auto const source = sources_.find(peer);
    return source != sources_.end() ? source->second : nullptr;
}

bool Pex::receive(Ticket const& grant, Endpoint const& from, lt::span<char const> frame,
                  Clock::time_point now)
{
    std::lock_guard lock(mutex_);
    auto const sender = sources_.find(from);
    if (!grant || sender == sources_.end() || grant != sender->second) return false;
    for (auto it = cooldown_.begin(); it != cooldown_.end();) {
        if (now >= it->second) it = cooldown_.erase(it);
        else ++it;
    }
    // More authorized connections do not grant more publishers per minute.
    if (cooldown_.size() == ITO_PEX_PEERS
        || !cooldown_.emplace(from, now + std::chrono::minutes(1)).second) return false;
    lt::string_view added, added6;
    if (!decode(frame, added, added6)) return false;
    auto next = pending_;
    auto collect = [&](lt::string_view hints, bool v6) {
        std::size_t const width = v6 ? 16 : 4;
        while (!hints.empty()) {
            auto const* p = reinterpret_cast<uint8_t const*>(hints.data());
            ito_lt_endpoint candidate{};
            candidate.family = v6 ? 6 : 4;
            std::copy_n(p, width, candidate.address);
            candidate.port = uint32_t(p[width]) << 8 | p[width + 1];
            hints.remove_prefix(width + 2);
            if (!eligible(candidate)) continue;
            if (sources_.count(Endpoint(network::decode(candidate), uint16_t(candidate.port)))) continue;
            auto const duplicate = [&](auto const& peer) {
                return peer.family == candidate.family && peer.port == candidate.port
                    && std::equal(candidate.address, candidate.address + width, peer.address);
            };
            if (std::any_of(next.peers, next.peers + next.count, duplicate)) continue;
            if (next.count == ITO_PEX_PEERS) return false;
            next.peers[next.count++] = candidate;
        }
        return true;
    };
    if (families_.ipv4 && !collect(added, false)) return false;
    if (families_.ipv6 && !collect(added6, true)) return false;
    pending_ = next;
    return true;
}

bool Pex::poll(ito_pex_page& output)
{
    std::lock_guard lock(mutex_);
    if (!families_.enabled()) return false;
    output = pending_;
    pending_ = {};
    return true;
}
}
