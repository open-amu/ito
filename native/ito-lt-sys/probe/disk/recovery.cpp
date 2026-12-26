// The host reopens the supervisor's pinned objects under one exclusive lock.
// Checkpoint bits are candidates only. Never publish raw bytes or persisted
// coverage to the disk worker before independent verification completes.
#include "jobs.hpp"
#include "recheck.hpp"
#include <cerrno>
#include <system_error>

namespace probe {
Pins disk::Files::pins() const
{
    return {directory_.identity(true), payload_.identity(false), boundary_.identity(false)};
}

disk::Files::Files(std::filesystem::path const& directory, lt::file_index_t selected,
                   Pins const& pins)
    : directory_(directory, &pins[0]),
      payload_(directory_, "payload.bin", &pins[1]),
      boundary_(directory_, "boundary.bin", &pins[2]),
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
            if (error.code() == std::error_condition(ENODATA, std::generic_category())) continue;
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
