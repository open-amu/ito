// Single-binding experiment. Never expose paths or descriptors to libtorrent.
#pragma once

#include <libtorrent/session_params.hpp>
#include <libtorrent/units.hpp>
#include <libtorrent/torrent_info.hpp>
#include <libtorrent/bitfield.hpp>
#include <array>
#include <cstdint>
#include <filesystem>
#include <memory>

namespace probe {
namespace disk { struct Session; }

// The supervisor retains read-only descriptors across this one process change.
// The numbers alone have no meaning after it releases the descriptors.
struct PinnedObject {
    std::uint64_t device, inode;
#ifdef _WIN32
    std::uint64_t high;
#endif
    bool operator==(PinnedObject const& other) const
    {
#ifdef _WIN32
        if (high != other.high) return false;
#endif
        return device == other.device && inode == other.inode;
    }
};
#ifdef _WIN32
inline constexpr char lock_name[] = ".ito-probe-lock";
#endif
using Pins = std::array<PinnedObject, 3>;
using Pieces = lt::typed_bitfield<lt::piece_index_t>;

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
    Pins authorize(std::filesystem::path const& directory, lt::file_index_t selected);
    // Before adding a torrent, reacquire exclusivity and check every claimed
    // piece. Only the resulting bitmap can pass the subsequent storage check.
    Pieces recover(std::filesystem::path const&, Pins const&, lt::torrent_info const& trusted,
                   lt::file_index_t selected, Pieces const& claimed);
    void seal();
    DiskSnapshot snapshot() const;
private:
    std::shared_ptr<disk::Session> session_;
};
}
