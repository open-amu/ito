// The host reopens the supervisor's pinned objects under one exclusive lock.
// Checkpoint bits are candidates only. Never publish raw bytes or persisted
// coverage to the disk worker before independent verification completes.
#include "jobs.hpp"
#include "recheck.hpp"
#include <fcntl.h>
#include <sys/stat.h>
#include <system_error>

namespace probe {
namespace {
constexpr int reopen_flags = O_RDWR | O_CLOEXEC | O_NONBLOCK | O_NOFOLLOW;

PinnedObject identity(int fd, bool directory)
{
    struct stat info{};
    if (::fstat(fd, &info) != 0) throw std::system_error(errno, std::generic_category());
    if (directory ? !S_ISDIR(info.st_mode) : !S_ISREG(info.st_mode) || info.st_nlink != 1)
        throw std::invalid_argument("unexpected checkpoint object");
    return {std::uint64_t(info.st_dev), std::uint64_t(info.st_ino)};
}

int reopen(int directory, PinnedObject parent, char const* name, PinnedObject expected)
{
    struct stat info{};
    if (!(identity(directory, true) == parent) ||
        ::fstatat(directory, name, &info, AT_SYMLINK_NOFOLLOW) != 0 ||
        !S_ISREG(info.st_mode) || info.st_nlink != 1 ||
        std::uint64_t(info.st_dev) != expected.device || std::uint64_t(info.st_ino) != expected.inode)
        throw std::invalid_argument("foreign checkpoint object");
    return ::openat(directory, name, reopen_flags);
}
}

Pins disk::Files::pins() const
{
    return {identity(directory_.get(), true), identity(payload_.get(), false),
            identity(boundary_.get(), false)};
}

disk::Files::Files(std::filesystem::path const& directory, lt::file_index_t selected,
                   Pins const& pins)
    : directory_(directory),
      payload_(reopen(directory_.get(), pins[0], "payload.bin", pins[1])),
      boundary_(reopen(directory_.get(), pins[0], "boundary.bin", pins[2])),
      selected_(selected)
{
    if (this->pins() != pins) throw std::invalid_argument("checkpoint object changed");
}

Pieces disk::Files::recheck(lt::torrent_info const& trusted, Pieces const& claimed)
{
    auto const& layout = trusted.files();
    if (!coverage_.empty() || !trusted.is_valid() || layout.piece_length() != lt::default_block_size
        || layout.total_size() > (64 << 20) || layout.num_files() > 4096
        || claimed.size() != layout.num_pieces() || selected_ < lt::file_index_t{}
        || selected_ >= layout.end_file() || layout.pad_file_at(selected_)
        || layout.file_size(selected_) <= 0)
        throw std::invalid_argument("unsupported recovery layout");
    Pieces verified(layout.num_pieces(), false);
    coverage_.resize(layout.num_pieces());
    std::array<char, lt::default_block_size> buffer{};
    for (auto piece : layout.piece_range()) {
        if (!claimed[piece]) continue;
        int const length = layout.piece_size(piece);
        try {
            read_slices(layout, {piece, 0, length}, buffer.data(), false);
        } catch (std::system_error const& error) {
            if (error.code().value() == ENODATA) continue;
            throw;
        }
        if (!matches_piece(trusted, piece, {buffer.data(), length})) continue;
        coverage_[static_cast<int>(piece)] = length;
        verified.set_bit(piece);
    }
    return verified;
}

Pieces Disk::recover(std::filesystem::path const& directory, Pins const& pins,
                     lt::torrent_info const& trusted, lt::file_index_t selected,
                     Pieces const& claimed)
{
    {
        std::lock_guard lock(session_->gate);
        if (session_->access != disk::Access::waiting || session_->layout ||
            session_->files || session_->facts.sealed)
            throw std::logic_error("recovery requires a new session");
        session_->access = disk::Access::authorizing;
    }
    std::unique_ptr<disk::Files> files;
    Pieces verified;
    std::optional<disk::Rechecked> checked;
    try {
        files = std::make_unique<disk::Files>(directory, selected, pins);
        verified = files->recheck(trusted, claimed);
        checked.emplace(disk::Rechecked{trusted.info_hashes(), verified, trusted.files()});
    } catch (...) {
        files.reset();
        session_->finish_authorization(nullptr);
        throw;
    }
    if (!session_->finish_authorization(std::move(files), std::move(checked)))
        throw std::logic_error("disk sealed during recovery");
    return verified;
}
}
