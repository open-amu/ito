// Order is a piece preference within a confirmed file mask. Keep the
// original file priorities, disk routes and upload coverage unchanged.
#pragma once

#include "owner.hpp"
#include <libtorrent/aux_/session_impl.hpp>
#include <libtorrent/torrent.hpp>
#include <future>

namespace ito::native::torrent {
namespace preferences {
using Pieces = lt::aux::vector<lt::download_priority_t, lt::piece_index_t>;
using Settings = lt::settings_pack;

// Random startup, contiguous requests and automatic sequential picking
// can all bypass ordinary ranks. Restore the exact prior settings when
// the last preference leaves this one-torrent session.
inline Settings settings(int startup, int whole, bool sequential)
{
    Settings result;
    result.set_int(Settings::initial_picker_threshold, startup);
    result.set_int(Settings::whole_pieces_threshold, whole);
    result.set_bool(Settings::auto_sequential, sequential);
    return result;
}

inline bool policy(lt::aux::session_impl& session, bool active, bool change,
                   std::optional<Settings>& ordinary)
{
    auto const& actual = session.settings();
    if (change && active != ordinary.has_value()) {
        if (active) {
            ordinary = settings(actual.get_int(Settings::initial_picker_threshold),
                                actual.get_int(Settings::whole_pieces_threshold),
                                actual.get_bool(Settings::auto_sequential));
            session.apply_settings_pack_impl(settings(0, 0, false));
        } else {
            session.apply_settings_pack_impl(*ordinary);
            ordinary.reset();
        }
    }
    return !active || (!actual.get_int(Settings::initial_picker_threshold)
        && !actual.get_int(Settings::whole_pieces_threshold)
        && !actual.get_bool(Settings::auto_sequential));
}
}

inline uint32_t Owner::preferences(uint8_t const* flags, uint32_t count, uint32_t* matches)
{
    if (!source_.known() || count != static_cast<uint32_t>(source_.metadata().num_files()))
        return ITO_LT_INVALID;
    if (!ready() || !motion_.stable() || !selection_.confirmed()
        || observations_.health().needs_recheck() || disk_.upload().status().suspect >= 0)
        return ITO_LT_BUSY;
    auto const& layout = source_.metadata().files();
    auto const& selected = selection_.expected();
    preferences::Pieces pieces(static_cast<size_t>(layout.num_pieces()), lt::dont_download);
    bool active = false;
    for (auto file : layout.file_range()) {
        int const slot = static_cast<int>(file);
        if (flags[slot] > 1) return ITO_LT_INVALID;
        if (selected.at(slot) == lt::dont_download) {
            if (flags[slot]) return ITO_LT_INVALID;
            continue;
        }
        if (layout.pad_file_at(file)) return ITO_LT_FAILED;
        active = active || flags[slot] != 0;
        if (!layout.file_size(file)) continue;
        auto const first = layout.file_offset(file);
        auto const last = first + layout.file_size(file) - 1;
        auto const rank = flags[slot] ? Reads::first : lt::default_priority;
        for (auto i = first / layout.piece_length(); i <= last / layout.piece_length(); ++i) {
            auto& piece = pieces[lt::piece_index_t{static_cast<int>(i)}];
            piece = std::max(piece, rank);
        }
    }
    bool const same = preferred_.empty() ? !active
        : std::equal(preferred_.begin(), preferred_.end(), flags, flags + count);
    if (matches && !same) {
        *matches = 0;
        return ITO_LT_OK;
    }
    bool const change = !matches && !same;
    std::vector<bool> promoted;
    if (change && active) {
        promoted.reserve(pieces.size());
        for (auto rank : pieces) promoted.push_back(rank == Reads::first);
    }
    observations_.reads().keep_deadlines(pieces);
    // No concurrent owner call. The network thread sees the same picker
    // before and after assignment, with no asynchronous file-priority job.
    std::packaged_task<bool()> apply([&, session = backend_->native_handle()] {
        auto const torrent = source_.handle().native_handle();
        if (!session || !torrent || &torrent->session() != session.get()
            || torrent->is_aborted() || torrent->is_deleted()) return false;
        lt::aux::vector<lt::download_priority_t, lt::file_index_t> files;
        torrent->file_priorities(&files);
        if (!std::equal(selected.begin(), selected.end(), files.begin(), files.end())) return false;
        if (!preferences::policy(*session, active, change, ordinary_)) return false;
        // A seed may discard the picker. Without it user_have_piece
        // checks the have-all bit, unlike the potentially stale state enum.
        if (!torrent->has_picker()) return torrent->user_have_piece(lt::piece_index_t{0});
        for (auto index : pieces.range()) {
            if ((torrent->piece_priority(index) == lt::dont_download)
                != (pieces[index] == lt::dont_download)) return false;
        }
        if (change) torrent->prioritize_pieces(pieces);
        for (auto index : pieces.range()) {
            if (!torrent->user_have_piece(index) && torrent->piece_priority(index) != pieces[index])
                return false;
        }
        return true;
    });
    auto verified = apply.get_future();
    lt::post(backend_->get_context(), [task = std::move(apply)]() mutable { task(); });
    if (!verified.get()) return ITO_LT_FAILED;
    if (matches) *matches = 1;
    if (change) {
        observations_.reads().prefer(std::move(promoted));
        if (active) preferred_.assign(flags, flags + count);
        else preferred_.clear();
    }
    return ITO_LT_OK;
}
}
