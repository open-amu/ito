// A torrent can be gone from the session while its last disk operation
// still owns the file. Wait for both identities before replacing either.
#pragma once

#include "disk.hpp"
#include <libtorrent/session.hpp>
#include <libtorrent/torrent_handle.hpp>
#include <array>
#include <chrono>
#include <filesystem>
#include <stdexcept>
#include <string>

namespace seeding {
inline void require(bool ok, char const* reason)
{
    if (!ok) throw std::runtime_error(reason);
}

// The probe owns one session and one worker. It accepts at most one
// outstanding block per receiver in each measured wave. On an interrupted
// channel let the native abort cancel pending reads and join the worker.
class Session {
    struct Member {
        lt::torrent_handle handle;
        std::uint64_t generation = 0;
        bool checked = false;
        bool removed = false;
        bool damaged = false;
    };
    std::array<Member, 100> members_{};
    std::filesystem::path const directory_;
    std::uint16_t const port_;
    Disk disk_;
    lt::session session_;

    void alerts();
    template<class Ready>
    void await(Ready ready, char const* reason)
    {
        using namespace std::chrono;
        auto const until = steady_clock::now() + seconds(30);
        do {
            alerts();
            if (ready(disk_.snapshot())) return;
            session_.wait_for_alert(milliseconds(10));
        } while (steady_clock::now() < until);
        throw std::runtime_error(reason);
    }

public:
    Session(std::uint32_t port, std::filesystem::path root);
    void add(unsigned begin, unsigned end);
    void remove(unsigned index);
    void inspect(std::string const& command, unsigned index);
    void gate(bool closed) { disk_.gate(closed); }
    void drain();
};
}
