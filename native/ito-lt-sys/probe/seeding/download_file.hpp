// Keep an independent record of which native writes reached each new file.
// A seek may only select a piece that has never received even one write.
#pragma once

#include "download.hpp"
#include <libtorrent/hasher.hpp>
#include <bitset>
#include <cstring>
#include <fcntl.h>
#include <stdexcept>
#include <string>
#include <sys/stat.h>
#include <unistd.h>
#include <vector>

namespace seeding::transfer {
constexpr unsigned length = 16 << 20;
constexpr unsigned width = 256 << 10;
constexpr unsigned block = ITO_LT_BLOCK;
constexpr unsigned pieces = length / width;
constexpr unsigned rate = 2 << 20;
static_assert(ITO_LT_MAX_SESSIONS == 8 && block == 16384 && ITO_LT_MAX_TRANSFER >= width);

inline void check(bool ok, char const* reason)
{
    if (!ok) throw std::runtime_error(reason);
}

// The little-endian block number names both the task and its position.
inline void fill(unsigned task, unsigned piece, uint8_t* bytes)
{
    for (unsigned pos = 0; pos < width; pos += 4) {
        auto const word = (task * length + piece * width + pos) / block;
        for (unsigned n = 0; n < 4; ++n) bytes[pos + n] = uint8_t(word >> (8 * n));
    }
}

inline std::string magnet(unsigned task, uint8_t* bytes)
{
    std::string info = "d6:lengthi16777216e4:name1:x12:piece lengthi262144e6:pieces1280:";
    for (unsigned p = 0; p < pieces; ++p) {
        fill(task, p, bytes);
        info.append(lt::hasher(reinterpret_cast<char const*>(bytes), width).final().data(), 20);
    }
    info += 'e';
    auto const topic = lt::hasher(info.data(), int(info.size())).final();
    std::string uri = "magnet:?xt=urn:btih:";
    constexpr char hex[] = "0123456789abcdef";
    for (uint8_t const byte : topic) {
        uri += hex[byte >> 4];
        uri += hex[byte & 15];
    }
    return uri;
}

// One exclusive descriptor per writer through final readback. The supervisor
// owns the temporary directory and removes the files after the process exits.
class File {
    int file_ = -1;
    std::bitset<length / block> written_;
    std::bitset<pieces> touched_;
    uint64_t last_ = 0;
    unsigned task_ = 0;
    std::vector<uint8_t> expected_ = std::vector<uint8_t>(width);
public:
    File() = default;
    File(File const&) = delete;
    ~File() { if (file_ >= 0) ::close(file_); }

    void create(std::filesystem::path const& root, unsigned task)
    {
        task_ = task;
        auto const path = root / std::to_string(task);
        file_ = ::open(path.c_str(), O_RDWR | O_CREAT | O_EXCL | O_CLOEXEC | O_NOFOLLOW, 0600);
        check(file_ >= 0, "cannot create download");
    }

    bool untouched(unsigned piece) const { return !touched_.test(piece); }
    bool complete() const { return written_.all(); }

    void await_write(uint64_t session) const
    {
        uint64_t next{};
        check(ito_lt_torrent_wait_disk(session, last_, 1000, &next) == ITO_LT_OK,
              "download disk wait failed");
    }

    bool serve(uint64_t session, uint8_t* bytes)
    {
        ito_lt_request job{};
        check(ito_lt_torrent_poll(session, &job, bytes, ITO_LT_MAX_TRANSFER) == ITO_LT_OK,
              "download disk poll failed");
        if (!job.ticket) return false;
        check(job.ticket > last_, "repeated disk ticket");
        last_ = job.ticket;
        bool const read = job.kind == ITO_LT_READ;
        if (job.kind == ITO_LT_FLUSH) {
            check(!job.offset && !job.length && ::fsync(file_) == 0, "cannot flush download");
        } else {
            check(job.length && job.length <= width && job.offset <= length - job.length
                  && job.offset % block == 0 && job.length % block == 0, "invalid download range");
            if (read) {
                check(::pread(file_, bytes, job.length, off_t(job.offset)) == job.length,
                      "short download read");
            } else {
                check(job.kind == ITO_LT_WRITE
                      && ::pwrite(file_, bytes, job.length, off_t(job.offset)) == job.length,
                      "invalid or failed download write");
                for (auto pos = job.offset; pos < job.offset + job.length; pos += block) {
                    check(!written_.test(pos / block), "repeated download write");
                    written_.set(pos / block);
                    touched_.set(pos / width);
                }
            }
        }
        check(ito_lt_torrent_complete(session, job.ticket, 1, read ? bytes : nullptr,
                                      read ? job.length : 0) == ITO_LT_OK, "disk reply rejected");
        return true;
    }

    void verify(unsigned piece, uint8_t const* bytes)
    {
        fill(task_, piece, expected_.data());
        check(!std::memcmp(expected_.data(), bytes, width), "wrong download content");
    }

    void finish(uint8_t* bytes)
    {
        struct stat stat{};
        check(::fstat(file_, &stat) == 0 && stat.st_size == length, "wrong download size");
        for (unsigned p = 0; p < pieces; ++p) {
            check(::pread(file_, bytes, width, p * width) == width, "incomplete download");
            verify(p, bytes);
        }
        auto const result = ::close(file_);
        file_ = -1;
        check(result == 0, "download close failed");
    }
};
}
