// A single position-dependent payload across all nine immutable torrent layouts.
#pragma once

#include <libtorrent/fwd.hpp>
#include <chrono>
#include <memory>
#include <stdexcept>
#include <string_view>

namespace playback {
constexpr int mib = 1 << 20;
constexpr int length = 64 * mib;
constexpr int block = 4096;
using Clock = std::chrono::steady_clock;

inline void require(bool condition)
{
    if (!condition) throw std::runtime_error("invalid playback observation");
}

inline char expected(int offset)
{
    return static_cast<char>((offset + (offset >> 8) + (offset >> 16) + (offset >> 24)) % 251);
}

std::shared_ptr<lt::torrent_info> fixture(int width, std::string_view protocol, int bytes = length);
void signal(std::string_view stage);
void inspect(lt::alert const* event);
class Stream;
void measure(lt::session&, lt::torrent_handle const&, int width, int rounds, int bytes, Stream* = nullptr);
}
