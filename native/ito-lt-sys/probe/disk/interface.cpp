// Only the host's authorization and the exact priority vector together can
// grant I/O. Neither a successful metadata exchange nor resume data can do so.
#include "interface.hpp"
#include <libtorrent/add_torrent_params.hpp>
#include <libtorrent/download_priority.hpp>
#include <algorithm>
#include <cerrno>

namespace probe::disk {
namespace {
lt::storage_error denied()
{
    return lt::storage_error(lt::error_code(EACCES, lt::generic_category()), lt::operation_t::file_open);
}

bool supported(lt::file_storage const& layout)
{
    if (!layout.is_valid() || layout.total_size() <= 0 || layout.total_size() > (64 << 20) ||
        layout.num_files() > 4096 || layout.piece_length() > (4 << 20) ||
        layout.piece_length() % lt::default_block_size != 0)
        return false;
    for (auto index : layout.file_range()) {
        if (layout.file_flags(index) & lt::file_storage::flag_symlink) return false;
    }
    return layout.num_pieces() == 1 + (layout.total_size() - 1) / layout.piece_length();
}

bool corresponds(Rechecked const& proof, lt::storage_params const& params)
{
    auto const& layout = proof.layout;
    auto const& current = params.files;
    if (params.info_hash != proof.hashes.get_best() || current.num_files() != layout.num_files()
        || current.piece_length() != layout.piece_length()) return false;
    for (auto index : layout.file_range()) {
        if (current.file_size(index) != layout.file_size(index)
            || current.file_offset(index) != layout.file_offset(index)
            || current.pad_file_at(index) != layout.pad_file_at(index)) return false;
    }
    return true;
}

bool permitted(Session& session, Priorities const& priorities)
{
    if (session.facts.sealed || !session.layout ||
        priorities.end_index() != session.layout->end_file()) return false;
    bool any = false;
    for (auto index : priorities.range()) {
        if (priorities[index] == lt::dont_download) continue;
        if (!session.files || session.files->selected() != index ||
            session.layout->pad_file_at(index) || session.layout->file_size(index) == 0) return false;
        any = true;
    }
    // The initial all-zero barrier can never restore a revoked write capability.
    if (session.access == Access::selected && !any) return false;
    if (any && session.access != Access::ready && session.access != Access::selected) return false;
    if (any) session.access = Access::selected;
    return true;
}
}

lt::storage_holder Interface::new_torrent(lt::storage_params const& params,
                                         std::shared_ptr<void> const&)
{
    auto layout = supported(params.files) ? std::make_unique<lt::file_storage>(params.files) : nullptr;
    std::lock_guard lock(session_->gate);
    if (!layout || session_->layout || session_->facts.sealed ||
        (session_->rechecked && !corresponds(*session_->rechecked, params))) {
        ++session_->facts.failures;
        return {lt::storage_index_t{1}, *this};
    }
    session_->layout = std::move(layout);
    return {lt::storage_index_t{}, *this};
}

void Interface::async_check_files(lt::storage_index_t storage, lt::add_torrent_params const* resume,
    lt::aux::vector<std::string, lt::file_index_t> links, Check handler)
{
    // A checkpoint never grants coverage by itself. Only the host's
    // independently rehashed bitmap can authorize a nonempty storage.
    bool accepted;
    {
        std::lock_guard lock(session_->gate);
        bool const registered = session_->layout && storage == lt::storage_index_t{};
        auto const& checked = session_->rechecked;
        bool const matches = checked
            ? resume && resume->info_hashes == checked->hashes && resume->have_pieces == checked->pieces
            : !resume || resume->have_pieces.count() == 0;
        accepted = registered && matches && session_->access == Access::waiting &&
            !session_->facts.sealed && links.empty() &&
            (!resume || (!(resume->flags & (lt::torrent_flags::seed_mode | lt::torrent_flags::no_verify_files))
                && resume->verified_pieces.count() == 0 && resume->unfinished_pieces.empty()));
        if (accepted) {
            session_->access = checked ? Access::ready : Access::checked;
            session_->rechecked.reset();
        } else if (registered) {
            session_->facts.sealed = true;
            ++session_->facts.failures;
        }
    }
    lt::post(context_, [accepted, handler = std::move(handler)] {
        if (accepted) handler(lt::status_t::no_error, {});
        else handler(lt::status_t::fatal_disk_error, denied());
    });
}

void Interface::async_set_file_priority(lt::storage_index_t storage, Priorities priorities,
                                         Update handler)
{
    bool accepted;
    {
        std::lock_guard lock(session_->gate);
        accepted = storage == lt::storage_index_t{} && permitted(*session_, priorities);
        if (!accepted) ++session_->facts.failures;
    }
    if (!accepted) std::fill(priorities.begin(), priorities.end(), lt::dont_download);
    lt::post(context_, [accepted, handler = std::move(handler), p = std::move(priorities)]() mutable {
        handler(accepted ? lt::storage_error{} : denied(), std::move(p));
    });
}

void Interface::async_release_files(lt::storage_index_t storage, Done handler)
{
    // Completion triggers this too. There is no evictable file pool. The two
    // authorization descriptors remain pinned for read_piece until stop.
    jobs_.submit(storage, {Work::release, {}, [handler = std::move(handler)](auto const&) {
        if (handler) handler();
    }, {}});
}

void Interface::async_stop_torrent(lt::storage_index_t storage, Done handler)
{
    jobs_.submit(storage, {Work::stop, {}, [handler = std::move(handler)](auto const&) {
        if (handler) handler();
    }, {}});
}

void Interface::remove_torrent(lt::storage_index_t storage)
{
    if (storage != lt::storage_index_t{}) return;
    std::lock_guard lock(session_->gate);
    session_->facts.sealed = true;
    session_->facts.detached = true;
}

void Interface::async_clear_piece(lt::storage_index_t storage, lt::piece_index_t piece,
                                   std::function<void(lt::piece_index_t)> handler)
{
    jobs_.submit(storage, {Work::clear,
        [piece](Files& files, auto const& layout, DiskSnapshot&) { files.clear(layout, piece); },
        [piece, handler = std::move(handler)](auto const&) { handler(piece); }, {}});
}

void Interface::async_move_storage(lt::storage_index_t, std::string path, lt::move_flags_t, Move handler)
{
    lt::post(context_, [handler = std::move(handler), path = std::move(path)] {
        handler(lt::status_t::fatal_disk_error, path, denied());
    });
}

void Interface::async_delete_files(lt::storage_index_t, lt::remove_flags_t, Complete handler)
{
    lt::post(context_, [handler = std::move(handler)] { handler(denied()); });
}

void Interface::async_rename_file(lt::storage_index_t, lt::file_index_t file, std::string name,
                                  Rename handler)
{
    lt::post(context_, [handler = std::move(handler), file, name = std::move(name)] {
        handler(name, file, denied());
    });
}

std::vector<lt::open_file_state> Interface::get_status(lt::storage_index_t storage) const
{
    std::lock_guard lock(session_->gate);
    if (storage != lt::storage_index_t{} || !session_->files || session_->facts.closed) return {};
    return {{session_->files->selected(), lt::file_open_mode::read_write, lt::clock_type::now()}};
}
}
