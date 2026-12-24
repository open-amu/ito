// A disposable encrypted receiver keeps one 64 MiB payload in RAM. The
// peer callback samples arrivals before the disabled disk discards them.
// Verify every piece against the original metadata after stopping the clock.
#pragma once

#include "sample.hpp"
#include <libtorrent/disk_interface.hpp>
#include <libtorrent/extensions.hpp>
#include <libtorrent/hasher.hpp>
#include <libtorrent/peer_request.hpp>
#include <algorithm>
#include <array>
#include <chrono>
#include <cstring>
#include <iostream>
#include <memory>
#include <mutex>
#include <stdexcept>
#include <utility>

namespace throughput {
class Receiver final : public lt::torrent_plugin {
    using Clock = std::chrono::steady_clock;
    static constexpr int block = lt::default_block_size;
    static constexpr int count = length / block;
    static_assert(length % block == 0 && mib % block == 0);

    // The supervisor bounds the session lifetime. The torrent owns this
    // recorder, and only callbacks belonging to this torrent may fill it.
    struct Capture {
        std::mutex gate;
        std::array<char, length> bytes;
        std::array<bool, count> seen{};
        int blocks = 0;
        bool invalid = false;
        int previous = -1;
        Clock::time_point last{};
        std::array<long long, count> gaps{};
        std::array<long long, 8> windows{};
        long long between = 0;
        int changes = 0;

        void append(lt::peer_request const& request, lt::span<char const> data)
        {
            auto const now = Clock::now();
            auto const piece = static_cast<int>(request.piece);
            std::lock_guard lock(gate);
            if (piece < 0 || piece >= length / mib || request.start < 0
                || request.start > mib - block || request.start % block
                || request.length != block || data.size() != block) {
                invalid = true;
                return;
            }
            int const pos = piece * mib + request.start;
            if (seen[pos / block]) {
                invalid = true;
                return;
            }
            seen[pos / block] = true;
            if (blocks) {
                auto const ns = std::chrono::duration_cast<std::chrono::nanoseconds>(now - last);
                gaps[blocks] = ns.count();
                windows[blocks / (count / 8)] += ns.count();
                if (piece != previous) {
                    ++changes;
                    between += ns.count();
                }
            }
            ++blocks;
            previous = piece;
            last = now;
            std::memcpy(bytes.data() + pos, data.data(), block);
        }
    };
    std::shared_ptr<Capture> capture_ = std::make_shared<Capture>();

    struct Peer final : lt::peer_plugin {
        explicit Peer(std::shared_ptr<Capture> capture) : capture_(std::move(capture)) {}
        std::shared_ptr<Capture> capture_;
        bool on_piece(lt::peer_request const& request, lt::span<char const> data) override
        {
            capture_->append(request, data);
            return false;
        }
    };

public:
    std::shared_ptr<lt::peer_plugin> new_connection(lt::peer_connection_handle const&) override
    {
        return std::make_shared<Peer>(capture_);
    }

    void report(lt::torrent_info const& info)
    {
        auto& c = *capture_;
        {
            // Once full, every valid slot is occupied. Further callbacks
            // can only set invalid and cannot mutate the recorded data.
            std::lock_guard lock(c.gate);
            if (c.invalid || c.blocks != count) throw std::runtime_error("incomplete memory receiver");
        }
        if (info.piece_length() != mib || info.total_size() != length)
            throw std::runtime_error("unexpected receiver metadata");
        for (int i = 0; i < length / mib; ++i) {
            auto const hash = lt::hasher(c.bytes.data() + i * mib, mib).final();
            if (hash != info.hash_for_piece(lt::piece_index_t{i}))
                throw std::runtime_error("incorrect received piece");
        }
        // There are count-1 intervals. Index zero is the unused first sample.
        std::sort(c.gaps.begin() + 1, c.gaps.end());
        long long sum = 0;
        for (auto ns : c.gaps) sum += ns;
        std::cout << "arrival " << c.blocks << ' ' << sum << ' ' << c.changes << ' ' << c.between
                  << ' ' << c.gaps[count / 2] << ' ' << c.gaps[(95 * (count - 1) + 99) / 100]
                  << ' ' << c.gaps.back();
        for (auto ns : c.windows) std::cout << ' ' << ns;
        std::cout << std::endl;
    }
};

int receiver_check();
}
