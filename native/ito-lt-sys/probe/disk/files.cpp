// The fixture creates both targets in one pinned, trusted directory.
// Boundary bytes occupy their absolute torrent offsets in a separate sparse file.
#include "files.hpp"
#include <libtorrent/disk_interface.hpp>
#include <algorithm>
#include <stdexcept>

namespace probe::disk {
namespace {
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
}

Descriptor::~Descriptor() { close(); }

Files::Files(std::filesystem::path const& directory, lt::file_index_t selected)
    : directory_(directory),
      payload_(directory_, "payload.bin"),
      boundary_(directory_, "boundary.bin"),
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
            payload_.write(bytes, slice.offset, slice.size);
            counts.payload += slice.size;
        } else if (!layout.pad_file_at(slice.file_index)) {
            boundary_.write(bytes, cursor, slice.size);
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
            (payload ? payload_ : boundary_).read(bytes, payload ? slice.offset : cursor, slice.size);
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
    if (closed_) return close_ok_;
    bool const payload_ok = payload_.flush();
    return boundary_.flush() && payload_ok;
}

bool Files::close()
{
    if (closed_) return close_ok_;
    bool const synced = flush();
    closed_ = true;
    bool const payload_ok = payload_.close();
    bool const boundary_ok = boundary_.close();
    close_ok_ = directory_.close() && payload_ok && boundary_ok && synced;
    return close_ok_;
}
}
