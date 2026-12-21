// An exact number of whole v1 pieces keeps per-direction goodput comparable.
#pragma once

#include <libtorrent/torrent_info.hpp>
#include <memory>

namespace throughput {
constexpr int mib = 1 << 20;
constexpr int length = 64 * mib;
constexpr int rate = 512 * mib;

std::shared_ptr<lt::torrent_info> generate(int width);
}
