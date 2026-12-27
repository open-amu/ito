// The seed grants reads only from one immutable position-derived v1 layout.
#pragma once

#include <libtorrent/session_params.hpp>
#include <libtorrent/torrent_info.hpp>
#include <memory>
#include <string>

namespace throughput {
struct Fixture {
    int width;
    std::int64_t bytes;
    std::string file;
    int files = 1;
};
void create(Fixture const&);
std::shared_ptr<lt::torrent_info> load(Fixture const&);
lt::disk_io_constructor_type synthetic(std::shared_ptr<lt::torrent_info const> source);
void fill(char* destination, std::uint64_t offset, int size);
}
