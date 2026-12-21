// Only the fixture supervisor creates the private directory and supplies a peer.
// The app never accepts arbitrary magnets, sources or checkpoint locations.
#pragma once
#include "alerts.hpp"
#include "../disk/probe.hpp"
#include "../fixture/layout.hpp"
#include <filesystem>
#include <libtorrent/torrent_info.hpp>

namespace probe {
namespace fs = std::filesystem;

inline bool managed_restart(std::string const& mode)
{
    return mode == "managed_restart" || mode == "managed_corrupt" || mode == "managed_boundary";
}

struct Trial {
    std::string mode;
    fs::path output;
    lt::tcp::endpoint peer;
    lt::torrent_info source;
    lt::file_index_t selected;
    Disk* disk;
    lt::session& session;
    lt::torrent_handle handle;
    Alerts alerts;
    unsigned claimed = 0, preallocated = 0, restored = 0, parts = 0, read_bytes = 0;
    std::int64_t elapsed_us = 0;

    void wait(char const* stage, std::function<bool()> const& ready)
    {
        alerts.wait(session, handle, stage, ready);
    }
    bool interrupted() const { return mode == "crash" || mode == "managed_crash"; }
    Pieces partial_pieces() const;
    void start();
    void select();
    void transfer();
    void stop();
    void report() const;
};

lt::session_params client_settings(Disk* disk, bool diagnostics);
Pins supervisor_pins();
void check_fixture(lt::torrent_info const& source);
std::string part_name(lt::torrent_info const& source);
}
