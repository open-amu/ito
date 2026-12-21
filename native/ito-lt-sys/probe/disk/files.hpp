// Two pinned private files serve all piece slices. No name from metadata is used.
#pragma once

#include "probe.hpp"
#include <libtorrent/file_storage.hpp>
#include <libtorrent/peer_request.hpp>
#include <filesystem>
#include <vector>

namespace probe::disk {
struct Written {
    std::uint64_t payload = 0;
    std::uint64_t boundary = 0;
};

class Descriptor {
public:
    explicit Descriptor(int fd);
    explicit Descriptor(std::filesystem::path const& directory);
    Descriptor(Descriptor const&) = delete;
    Descriptor& operator=(Descriptor const&) = delete;
    ~Descriptor();
    int get() const { return fd_; }
    bool close();
private:
    int fd_;
};

class Files {
public:
    Files(std::filesystem::path const&, lt::file_index_t selected);
    Files(std::filesystem::path const&, lt::file_index_t selected, Pins const&);
    Pins pins() const;
    Pieces recheck(lt::torrent_info const&, Pieces const&);
    lt::file_index_t selected() const { return selected_; }
    void read(lt::file_storage const&, lt::peer_request, char*);
    Written write(lt::file_storage const&, lt::peer_request, char const*);
    void clear(lt::file_storage const&, lt::piece_index_t);
    bool flush();
    bool close();
private:
    // Only the private recheck path can read bytes without coverage.
    void read_slices(lt::file_storage const&, lt::peer_request, char*, bool require_coverage);
    // Declared first so unwinding always releases exclusivity last.
    Descriptor directory_, payload_, boundary_;
    lt::file_index_t selected_;
    // Reject sparse holes even if an out-of-order write extended the file.
    std::vector<int> coverage_;
    bool close_ok_ = false;
};
}
