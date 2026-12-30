// A picker alert may describe a request withdrawn before transmission.
// Observe actual BT messages across all connections of this one torrent.
#pragma once

#include "../sample.hpp"
#include <libtorrent/extensions.hpp>
#include <libtorrent/peer_request.hpp>
#include <libtorrent/session_stats.hpp>
#include <libtorrent/alert_types.hpp>
#include <bitset>
#include <cstdint>
#include <iostream>
#include <mutex>

namespace playback::cancels {
constexpr int unit = lt::default_block_size;
static_assert(unit == 16384);

struct Counters {
    int64_t requests = 0;
    int64_t cancels = 0;
    int64_t repeated = 0;
    int64_t received = 0;
    int64_t duplicates = 0;
    int64_t rejected = 0;
    bool invalid = false;

    bool drained() const
    {
        require(!invalid && received + rejected <= requests);
        return requests == received + rejected;
    }

    void report(lt::session_stats_alert const& event, int64_t bytes) const
    {
        auto value = [&](char const* name) {
            int const i = lt::find_metric_idx(name);
            require(i >= 0 && i < event.counters().size());
            return event.counters()[i];
        };
        auto const redundant = value("net.recv_redundant_bytes");
        auto const cancelled = value("ses.waste_piece_cancelled");
        auto const late = value("ses.waste_piece_seed");
        auto const end_game = value("ses.waste_piece_end_game");
        auto const unknown = value("ses.waste_piece_unknown");
        auto const timed_out = value("ses.waste_piece_timed_out");
        auto const closing = value("ses.waste_piece_closing");
        require(drained() && requests == value("ses.num_outgoing_request")
                && cancels == value("ses.num_outgoing_cancel") && received == value("ses.num_incoming_piece")
                && bytes == value("net.recv_payload_bytes") && bytes == received * unit
                && bytes == length + redundant && redundant == duplicates * unit
                && redundant == cancelled + late + end_game + unknown + timed_out + closing
                && (requests - repeated) * unit == length);
        std::cout << "{\"requests\":" << requests << ",\"cancels\":" << cancels
                  << ",\"repeated_bytes\":" << repeated * unit << ",\"rejected\":" << rejected
                  << ",\"payload_bytes\":" << bytes << ",\"duplicate_bytes\":" << duplicates * unit
                  << ",\"redundant_bytes\":" << redundant
                  << ",\"cancelled_bytes\":" << cancelled << ",\"late_bytes\":" << late
                  << ",\"end_game_bytes\":" << end_game << ",\"unknown_bytes\":" << unknown
                  << ",\"timed_out_bytes\":" << timed_out << ",\"closing_bytes\":" << closing;
    }
};

// The caller keeps this observer alive until the session joins. Only the
// network thread touches both one-bit-per-block histories, shared by the peers.
class Requests final : public lt::torrent_plugin {
    int const width_;
    std::bitset<length / unit> requested_;
    std::bitset<length / unit> received_;
    std::mutex gate_;
    Counters counts_;

    struct Peer final : lt::peer_plugin {
        Requests& owner;
        explicit Peer(Requests& trace) : owner(trace) {}

        // A rejected retry costs no payload. Count repeated requests and
        // actual duplicate arrivals independently, even across suppliers.
        bool repeat(lt::peer_request const& r, std::bitset<length / unit>& seen)
        {
            auto const piece = static_cast<int>(r.piece);
            if (piece < 0 || piece >= length / owner.width_ || r.start < 0
                || r.start >= owner.width_ || r.start % unit || r.length != unit) {
                owner.counts_.invalid = true;
                return false;
            }
            auto const index = (piece * owner.width_ + r.start) / unit;
            bool const repeated = seen[index];
            seen.set(index);
            return repeated;
        }

        void sent_request(lt::peer_request const& r) override
        {
            std::lock_guard lock(owner.gate_);
            ++owner.counts_.requests;
            if (repeat(r, owner.requested_)) ++owner.counts_.repeated;
        }

        void sent_cancel(lt::peer_request const&) override
        {
            std::lock_guard lock(owner.gate_);
            ++owner.counts_.cancels;
        }

        bool on_piece(lt::peer_request const& r, lt::span<char const>) override
        {
            std::lock_guard lock(owner.gate_);
            ++owner.counts_.received;
            if (repeat(r, owner.received_)) ++owner.counts_.duplicates;
            return false;
        }

        // The pinned FAST message counters cannot distinguish incoming
        // rejects reliably. Let libtorrent handle every message as usual.
        bool on_reject(lt::peer_request const&) override
        {
            std::lock_guard lock(owner.gate_);
            ++owner.counts_.rejected;
            return false;
        }
    };

public:
    explicit Requests(int width) : width_(width) {}

    std::shared_ptr<lt::peer_plugin> new_connection(lt::peer_connection_handle const&) override
    {
        return std::make_shared<Peer>(*this);
    }

    Counters snapshot()
    {
        std::lock_guard lock(gate_);
        return counts_;
    }
};
}
