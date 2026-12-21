// A validated layout permits offset translation only. Neither an upstream
// priority change nor a resume bitmap grants the host's write capability.
#include "interface.hpp"
#include <libtorrent/add_torrent_params.hpp>
#include <cerrno>

namespace ito::native::disk {
namespace {
lt::storage_error denied()
{
    return lt::storage_error(lt::error_code(EACCES, lt::generic_category()), lt::operation_t::file_open);
}

bool valid(Layout const& layout, Priorities const& priorities)
{
    if (priorities.end_index() != lt::file_index_t{layout.num_files()}) return false;
    for (auto index : priorities.range()) {
        if (priorities[index] == lt::dont_download) continue;
        if (layout.padding(index) || priorities[index] != lt::default_priority) return false;
    }
    return true;
}
}

lt::storage_holder Interface::new_torrent(lt::storage_params const& params,
                                          std::shared_ptr<void> const&)
{
    if (!state_->attach(params.files)) {
        state_->fail();
        return {lt::storage_index_t{1}, *this};
    }
    return {lt::storage_index_t{}, *this};
}

void Interface::remove_torrent(lt::storage_index_t storage)
{
    if (storage == lt::storage_index_t{}) state_->detach();
}

void Interface::async_check_files(lt::storage_index_t storage, lt::add_torrent_params const* resume,
    lt::aux::vector<std::string, lt::file_index_t> links, Check handler)
{
    // This interface only accepts a fresh download. No persisted bitmap can
    // substitute for an independent recheck of the host's pinned payloads.
    bool const fresh = !resume || (!(resume->flags & (lt::torrent_flags::seed_mode
        | lt::torrent_flags::no_verify_files)) && resume->have_pieces.count() == 0
        && resume->verified_pieces.count() == 0 && resume->unfinished_pieces.empty());
    bool const accepted = state_->attached(storage) && fresh && links.empty()
        && state_->check(resume == nullptr);
    if (!accepted) state_->fail();
    lt::post(context_, [handler = std::move(handler), accepted] {
        if (accepted) handler(lt::status_t::no_error, {});
        else handler(lt::status_t::fatal_disk_error, denied());
    });
}

void Interface::async_set_file_priority(lt::storage_index_t storage, Priorities priorities,
                                         Update handler)
{
    bool const accepted = state_->attached(storage) && valid(state_->layout(), priorities);
    if (!accepted) {
        priorities.assign(state_->attached(storage) ? state_->layout().num_files() : 0, lt::dont_download);
        state_->fail();
    }
    lt::post(context_, [handler = std::move(handler), accepted, p = std::move(priorities)]() mutable {
        handler(accepted ? lt::storage_error{} : denied(), std::move(p));
    });
}

void Interface::async_release_files(lt::storage_index_t storage, Done handler)
{
    jobs_.submit(storage, {Work::flush,
        [](Exchange& host, auto const&) { return host.flush(); },
        [handler = std::move(handler)](auto const&) { if (handler) handler(); }, {}});
}

void Interface::async_stop_torrent(lt::storage_index_t storage, Done handler)
{
    // libtorrent also uses stop for pause. The host retains its lease.
    async_release_files(storage, std::move(handler));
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
}
