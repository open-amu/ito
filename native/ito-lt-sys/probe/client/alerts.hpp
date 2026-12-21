// Consume a complete borrowed batch before asking for another one. Only bounded,
// owned data and diagnostic categories survive a call to pop_alerts.
#pragma once
#include <libtorrent/session.hpp>
#include <libtorrent/torrent_handle.hpp>
#include <functional>
#include <string>
#include <vector>

namespace probe {
struct Failure { char const* reason; };

inline void require(bool condition, char const* reason)
{
    if (!condition) throw Failure{reason};
}

struct Alerts {
    unsigned metadata = 0, checked = 0, priorities = 0, paused = 0, removed = 0;
    unsigned torrent_logs = 0, peer_logs = 0, blocks = 0, dropped = 0;
    unsigned failures = 0, denied = 0, renames = 0, finished = 0;
    bool expect_denial = false, lost_priority = false;
    lt::file_index_t renamed{-1};
    lt::piece_index_t received{-1};
    std::vector<char> piece;
    std::vector<char> checkpoint;
    std::vector<char const*> events;

    void record(char const* category);
    void collect(lt::session& session, lt::torrent_handle const& handle);
    void wait(lt::session& session, lt::torrent_handle const& handle,
              char const* stage, std::function<bool()> const& ready);
};
}
