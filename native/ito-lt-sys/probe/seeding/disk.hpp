// Observer for the isolated one-piece experiment. All counters refer to
// the current generation, retained through removal until a fresh grant.
#pragma once

#include <libtorrent/session_params.hpp>
#include <libtorrent/torrent_info.hpp>
#include <array>
#include <cstdint>
#include <filesystem>
#include <memory>

namespace seeding {
struct SeedSnapshot {
    uint64_t generation = 0, reads = 0, verified = 0, denied = 0;
    uint64_t bad_hash = 0, missing = 0;
    unsigned outstanding = 0;
    bool ready = false, removed = false;
};

struct DiskSnapshot {
    std::array<SeedSnapshot, 100> seeds{};
    unsigned files = 0, buffers = 0, queued = 0;
    unsigned peak_files = 0, peak_buffers = 0, peak_queue = 0;
    bool gated = false;
};

namespace disk { struct State; }

// One session installs one worker. The gate stops dispatch before opening
// a file or reserving a send buffer. Stop and abort always bypass it.
class Disk {
public:
    Disk();
    lt::disk_io_constructor_type constructor() const;
    uint64_t authorize(unsigned index, std::filesystem::path const& directory,
                       lt::torrent_info const& trusted);
    void gate(bool closed);
    DiskSnapshot snapshot() const;
private:
    std::shared_ptr<disk::State> state_;
};
}
