// The fixture creates both targets relative to one trusted directory descriptor.
// Boundary bytes occupy their absolute torrent offsets in a separate sparse file.
#include "files.hpp"
#include <libtorrent/disk_interface.hpp>
#include <algorithm>
#include <cerrno>
#include <fcntl.h>
#include <stdexcept>
#include <system_error>
#include <sys/file.h>
#include <unistd.h>
#include <utility>

namespace probe::disk {
namespace {
constexpr int create_flags = O_RDWR | O_CLOEXEC | O_NOFOLLOW | O_CREAT | O_EXCL;
constexpr int block = lt::default_block_size;

void check(bool ok)
{
    if (!ok) throw std::invalid_argument("invalid or unselected disk range");
}

std::int64_t position(lt::file_storage const& layout, lt::peer_request r,
    lt::file_index_t selected)
{
    check(r.piece >= lt::piece_index_t{} && r.piece < layout.end_piece());
    auto const size = layout.piece_size(r.piece);
    check(r.start >= 0 && r.length > 0 && r.length <= block && r.start <= size - r.length);
    auto const start = std::int64_t(static_cast<int>(r.piece)) * layout.piece_length();
    auto const offset = layout.file_offset(selected);
    check(start < offset + layout.file_size(selected) && start + size > offset);
    return start + r.start;
}

template<class Buffer, class Operation>
void transfer(int fd, Buffer data, std::int64_t offset, std::int64_t remaining, Operation op)
{
    while (remaining > 0) {
        auto const n = op(fd, data, static_cast<std::size_t>(remaining), offset);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) throw std::system_error(n == 0 ? ENODATA : errno, std::generic_category());
        remaining -= n;
        data += n;
        offset += n;
    }
}
}

Descriptor::Descriptor(int fd) : fd_(fd)
{
    if (fd < 0) throw std::system_error(errno, std::generic_category());
}

Descriptor::Descriptor(std::filesystem::path const& directory)
    : Descriptor(::open(directory.c_str(), O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC))
{
    if (::flock(fd_, LOCK_EX | LOCK_NB) != 0) throw std::system_error(errno, std::generic_category());
}

Descriptor::~Descriptor() { close(); }

bool Descriptor::close()
{
    return fd_ < 0 || ::close(std::exchange(fd_, -1)) == 0;
}

Files::Files(std::filesystem::path const& directory, lt::file_index_t selected)
    : directory_(directory),
      payload_(::openat(directory_.get(), "payload.bin", create_flags, 0600)),
      boundary_(::openat(directory_.get(), "boundary.bin", create_flags, 0600)),
      selected_(selected) {}

Written Files::write(lt::file_storage const& layout, lt::peer_request r, char const* bytes)
{
    auto cursor = position(layout, r, selected_);
    check(r.start % block == 0);
    auto const slices = layout.map_block(r.piece, r.start, r.length);
    auto const* next = bytes;
    for (auto const& slice : slices) {
        if (layout.pad_file_at(slice.file_index))
            check(std::all_of(next, next + slice.size, [](char c) { return c == 0; }));
        next += slice.size;
    }
    auto const slot = std::size_t(cursor / block);
    if (coverage_.size() <= slot) coverage_.resize(slot + 1);
    coverage_[slot] = 0;
    Written counts;
    for (auto const& slice : slices) {
        if (slice.file_index == selected_) {
            transfer(payload_.get(), bytes, slice.offset, slice.size, ::pwrite);
            counts.payload += slice.size;
        } else if (!layout.pad_file_at(slice.file_index)) {
            transfer(boundary_.get(), bytes, cursor, slice.size, ::pwrite);
            counts.boundary += slice.size;
        }
        cursor += slice.size;
        bytes += slice.size;
    }
    coverage_[slot] = r.length;
    return counts;
}

void Files::read(lt::file_storage const& layout, lt::peer_request r, char* bytes)
{
    read_slices(layout, r, bytes, true);
}

void Files::read_slices(lt::file_storage const& layout, lt::peer_request r, char* bytes,
                        bool require_coverage)
{
    auto cursor = position(layout, r, selected_);
    for (auto const& slice : layout.map_block(r.piece, r.start, r.length)) {
        if (layout.pad_file_at(slice.file_index)) {
            std::fill_n(bytes, slice.size, 0);
        } else {
            auto const end = cursor + slice.size;
            for (auto pos = cursor; require_coverage && pos < end; pos += block - pos % block) {
                auto const slot = std::size_t(pos / block);
                auto const needed = std::min<std::int64_t>(block, end - (pos / block) * block);
                check(slot < coverage_.size() && needed <= coverage_[slot]);
            }
            bool const payload = slice.file_index == selected_;
            transfer(payload ? payload_.get() : boundary_.get(), bytes,
                payload ? slice.offset : cursor, slice.size, ::pread);
        }
        bytes += slice.size;
        cursor += slice.size;
    }
}

void Files::clear(lt::file_storage const& layout, lt::piece_index_t piece)
{
    check(piece >= lt::piece_index_t{} && piece < layout.end_piece());
    auto const first = std::size_t(static_cast<int>(piece)) * (layout.piece_length() / block);
    if (first < coverage_.size()) {
        auto const end = std::min(coverage_.size(), first + layout.piece_length() / block);
        std::fill(coverage_.begin() + first, coverage_.begin() + end, 0);
    }
}

bool Files::flush()
{
    if (payload_.get() < 0) return close_ok_;
    bool const payload_ok = ::fsync(payload_.get()) == 0;
    return ::fsync(boundary_.get()) == 0 && payload_ok;
}

bool Files::close()
{
    if (payload_.get() < 0) return close_ok_;
    bool const synced = flush();
    bool const payload_ok = payload_.close();
    bool const boundary_ok = boundary_.close();
    close_ok_ = directory_.close() && payload_ok && boundary_ok && synced;
    return close_ok_;
}
}
