// Distinguish a request that reached disk from a delivered block. The
// supervisor independently checks each receiver and process counters.
#include "session.hpp"
#include <libtorrent/torrent_status.hpp>
#include <iostream>

namespace seeding {
void Session::inspect(std::string const& command, unsigned index)
{
    if (command == "fault") {
        auto& member = members_.at(index);
        require(member.generation && !member.damaged, "invalid fault");
        member.damaged = true;
        return;
    }
    if (command == "held" || command == "settled" || command == "denied") {
        await([&](DiskSnapshot const& s) {
            if (command == "denied")
                return members_.at(index).damaged && s.seeds.at(index).denied;
            if (command == "settled") {
                if (s.queued || s.files || s.buffers) return false;
                for (auto const& seed : s.seeds) if (seed.outstanding) return false;
                return true;
            }
            require(s.gated && !s.files && !s.buffers, "work escaped the gate");
            unsigned held = 0;
            for (unsigned i = 0; i < members_.size(); ++i) {
                if (s.seeds[i].outstanding) {
                    require(s.seeds[i].outstanding == 1 && members_[i].generation,
                            "multiple requests for one seed");
                    ++held;
                }
            }
            return held == index && s.queued == index;
        }, "disk observation timed out");
    } else {
        require(command == "member", "invalid observation");
    }
    auto const s = disk_.snapshot();
    if (command == "member") {
        auto const& item = s.seeds.at(index);
        std::cout << "member " << item.generation << ' ' << item.reads << ' ' << item.verified
                  << ' ' << item.denied << ' ' << item.outstanding << ' ' << int(item.removed)
                  << ' ' << item.bad_hash << ' ' << item.missing
                  << std::endl;
        return;
    }
    unsigned live = 0;
    std::uint64_t reads = 0, verified = 0, denied = 0, outstanding = 0;
    for (unsigned i = 0; i < members_.size(); ++i) {
        auto const& m = members_[i];
        if (!m.generation) continue;
        auto const& item = s.seeds[i];
        require(!m.removed && m.generation == item.generation && !item.removed,
                "seed generation changed");
        auto const status = m.handle.status();
        require(!status.total_payload_download
                && (m.damaged || (!status.errc && status.is_seeding)), "seed lost completion");
        ++live;
        reads += item.reads;
        verified += item.verified;
        denied += item.denied;
        outstanding += item.outstanding;
    }
    std::cout << command << ' ' << live << ' ' << reads << ' ' << verified << ' ' << denied
              << ' ' << outstanding << ' ' << s.files << ' ' << s.buffers
              << ' ' << s.peak_files << ' ' << s.peak_buffers << ' ' << s.peak_queue << std::endl;
}
}
