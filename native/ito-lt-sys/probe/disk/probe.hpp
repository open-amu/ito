// Single-binding experiment. Never expose paths or descriptors to libtorrent.
#pragma once

#include <libtorrent/session_params.hpp>
#include <libtorrent/units.hpp>
#include <cstdint>
#include <filesystem>
#include <memory>

namespace probe {
namespace disk { struct Session; }

struct DiskSnapshot {
    std::uint64_t writes = 0, reads = 0, v1_hashes = 0, v2_hashes = 0;
    std::uint64_t payload_bytes = 0, boundary_bytes = 0;
    unsigned pending = 0, peak_jobs = 0, stops = 0, releases = 0, failures = 0;
    bool sealed = false, closed = false, detached = false;
};

// The fixture owner provides one trusted private directory and one selection.
// After a fresh metadata check, one exclusive directory lock protects the two
// file descriptors. Seal before pause. A stop fence closes both descriptors
// before releasing the lock. Only removal proves detachment.
class Disk {
public:
    Disk();
    lt::disk_io_constructor_type constructor() const;
    void authorize(std::filesystem::path const& directory, lt::file_index_t selected);
    void seal();
    DiskSnapshot snapshot() const;
private:
    std::shared_ptr<disk::Session> session_;
};
}
