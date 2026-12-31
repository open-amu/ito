// Bind fixture identities at admission. Neither torrent names nor save paths
// can authorize another file. No file access under the admission mutex.
#include "disk/interface.hpp"
#include <libtorrent/add_torrent_params.hpp>
#include <algorithm>
#include <stdexcept>

namespace seeding {
namespace {
bool fixture(lt::file_storage const& files, std::string const& name)
{
    return files.num_files() == 1 && files.piece_length() == disk::length && files.num_pieces() == 1
        && files.file_size(disk::file) == disk::length && !files.pad_file_at(disk::file)
        && !(files.file_flags(disk::file) & lt::file_storage::flag_symlink)
        && files.file_path(disk::file) == name;
}
}

Disk::Disk() : state_(std::make_shared<disk::State>()) {}

lt::disk_io_constructor_type Disk::constructor() const
{
    return [state = state_](lt::io_context& io, lt::settings_interface const&, lt::counters&) {
        {
            std::lock_guard lock(state->mutex);
            if (state->installed) throw std::logic_error("disk already installed");
            state->installed = true;
        }
        return std::make_unique<disk::Interface>(io, state);
    };
}

uint64_t Disk::authorize(unsigned index, std::filesystem::path const& directory,
                         lt::torrent_info const& trusted)
{
    auto const name = "seed" + std::to_string(index);
    if (index >= disk::copies || !directory.is_absolute() || !trusted.is_valid() || trusted.priv()
        || !trusted.info_hashes().has_v1() || trusted.info_hashes().has_v2()
        || !fixture(trusted.files(), name) || !trusted.trackers().empty()
        || !trusted.web_seeds().empty() || !trusted.nodes().empty())
        throw std::invalid_argument("invalid seed fixture");
    auto grant = std::make_shared<disk::Grant>();
    grant->index = index;
    grant->topic = trusted.info_hashes().v1;
    auto const digest = trusted.hash_for_piece(disk::piece);
    std::copy(digest.begin(), digest.end(), grant->hashes.v1);
    grant->hashes.has_v1 = 1;
    grant->payload = directory / name;
    auto& identity = grant->identity;
    if (::lstat(grant->payload.c_str(), &identity) || !S_ISREG(identity.st_mode)
        || identity.st_size != disk::length || identity.st_nlink != 1)
        throw std::runtime_error("missing seed file");

    std::lock_guard lock(state_->mutex);
    auto& slot = state_->slots[index];
    auto& row = state_->facts.seeds[index];
    if (state_->closing || row.outstanding
        || (slot.phase != disk::Phase::vacant && slot.phase != disk::Phase::detached))
        throw std::logic_error("seed still occupied");
    auto const generation = row.generation + 1;
    auto const storage = generation * disk::copies + index;
    if (storage > UINT32_MAX) throw std::overflow_error("storage generations exhausted");
    grant->storage = lt::storage_index_t{static_cast<uint32_t>(storage)};
    slot = {disk::Phase::granted, std::move(grant)};
    row = {};
    row.generation = generation;
    return generation;
}

void Disk::gate(bool closed)
{
    std::lock_guard lock(state_->mutex);
    state_->facts.gated = closed && !state_->closing;
    state_->wake.notify_one();
}

DiskSnapshot Disk::snapshot() const
{
    std::lock_guard lock(state_->mutex);
    auto result = state_->facts;
    for (unsigned i = 0; i < disk::copies; ++i) {
        auto& row = result.seeds[i];
        row.ready = state_->current(i);
        auto const& slot = state_->slots[i];
        row.removed = slot.phase == disk::Phase::detached && !row.outstanding
            && (!result.files || state_->open_file != slot.grant->storage);
    }
    return result;
}

namespace disk {
lt::storage_holder Interface::new_torrent(lt::storage_params const& params,
                                          std::shared_ptr<void> const&)
{
    std::lock_guard lock(state_->mutex);
    for (auto& slot : state_->slots) {
        if (state_->closing || slot.phase != Phase::granted || slot.grant->topic != params.info_hash)
            continue;
        auto const& payload = slot.grant->payload;
        if (params.mapped_files || !params.priorities.empty() || payload.parent_path() != params.path
            || !fixture(params.files, payload.filename().string())) break;
        slot.phase = Phase::attached;
        return {slot.grant->storage, *this};
    }
    // Zero is not issued to any generation. Fail its subsequent file check.
    return {lt::storage_index_t{0}, *this};
}

void Interface::async_check_files(lt::storage_index_t storage, lt::add_torrent_params const* resume,
    lt::aux::vector<std::string, lt::file_index_t> links, Check handler)
{
    namespace flags = lt::torrent_flags;
    auto const forbidden = flags::seed_mode | flags::no_verify_files | flags::auto_managed | flags::paused;
    bool const complete = resume && links.empty() && (resume->flags & flags::upload_mode)
        && !(resume->flags & forbidden) && resume->have_pieces.size() == 1
        && resume->have_pieces.count() == 1 && resume->verified_pieces.empty()
        && resume->unfinished_pieces.empty() && resume->renamed_files.empty()
        && resume->file_priorities.empty() && resume->piece_priorities.empty();
    auto const topic = resume ? resume->info_hashes : lt::info_hash_t{};
    lt::post(io_, [storage, complete, topic, state = state_, done = std::move(handler)] {
        bool valid = false;
        {
            std::lock_guard lock(state->mutex);
            auto* slot = state->find(storage);
            if (slot && !state->closing && slot->phase == Phase::attached) {
                valid = complete && topic == lt::info_hash_t(slot->grant->topic);
                slot->phase = valid ? Phase::ready : Phase::stopped;
            }
        }
        if (valid) done(lt::status_t::no_error, {});
        else done(lt::status_t::fatal_disk_error, lt::storage_error(
            lt::error_code(EACCES, lt::generic_category()), lt::operation_t::file_open));
    });
}

void Interface::remove_torrent(lt::storage_index_t storage)
{
    std::lock_guard lock(state_->mutex);
    if (auto* slot = state_->find(storage)) slot->phase = Phase::detached;
    state_->wake.notify_one();
}
}
}
