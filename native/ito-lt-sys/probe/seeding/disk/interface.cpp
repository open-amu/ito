// Reads are the only payload jobs. Never call libtorrent with the queue
// locked. Refuse mutations through their actual completion channels.
#include "interface.hpp"
#include <boost/asio/error.hpp>
#include <algorithm>
#include <cerrno>
#include <stdexcept>

namespace seeding::disk {
namespace {
lt::storage_error denied()
{
    return lt::storage_error(lt::error_code(EROFS, lt::generic_category()), lt::operation_t::file_write);
}
}

void Interface::async_read(lt::storage_index_t storage, lt::peer_request const& request,
                           Read handler, lt::disk_job_flags_t flags)
{
    {
        std::lock_guard lock(state_->mutex);
        auto* slot = state_->find(storage);
        if (slot) {
            auto const index = slot->grant->index;
            auto& facts = state_->facts;
            auto& row = facts.seeds[index];
            ++row.reads;
            if (state_->current(index) && state_->outstanding < requests && (flags & force_copy)
                && request.piece == piece && request.length == ITO_LT_BLOCK
                && (request.start == 0 || request.start == ITO_LT_BLOCK)) {
                queue_.push_back({slot->grant, request.start, std::move(handler), {}});
                ++row.outstanding;
                ++state_->outstanding;
                ++facts.queued;
                facts.peak_queue = std::max(facts.peak_queue, facts.queued);
                state_->wake.notify_one();
                return;
            }
            ++row.denied;
        }
    }
    // The caller runs on the network thread. A rejected read must not
    // add an unbounded stream of rejected jobs to the completion queue.
    handler({}, lt::storage_error(boost::asio::error::operation_aborted, lt::operation_t::file_read));
}

void Interface::async_release_files(lt::storage_index_t, Done handler)
{
    if (!handler) return;
    std::unique_lock lock(state_->mutex);
    if (state_->joined) {
        lock.unlock();
        return lt::post(io_, std::move(handler));
    }
    if (state_->barriers == 4 * copies) throw std::runtime_error("seed barrier overflow");
    queue_.push_back({{}, 0, {}, std::move(handler)});
    ++state_->barriers;
    state_->wake.notify_one();
}

void Interface::async_stop_torrent(lt::storage_index_t storage, Done handler)
{
    {
        std::lock_guard lock(state_->mutex);
        if (auto* slot = state_->find(storage)) slot->phase = Phase::stopped;
        state_->wake.notify_one();
    }
    // Revocation makes every pending read for this storage dispatchable,
    // even with the gate closed or with all send buffers held.
    async_release_files(storage, std::move(handler));
}

void Interface::async_clear_piece(lt::storage_index_t storage, lt::piece_index_t index,
                                  std::function<void(lt::piece_index_t)> handler)
{
    async_stop_torrent(storage, [index, done = std::move(handler)] { done(index); });
}

std::vector<lt::open_file_state> Interface::get_status(lt::storage_index_t storage) const
{
    std::lock_guard lock(state_->mutex);
    if (!state_->facts.files || state_->open_file != storage) return {};
    return {{file, lt::file_open_mode::read_only, lt::clock_type::now()}};
}

bool Interface::async_write(lt::storage_index_t, lt::peer_request const&, char const*,
    std::shared_ptr<lt::disk_observer>, Complete handler, lt::disk_job_flags_t)
{
    lt::post(io_, [done = std::move(handler)] { done(denied()); });
    return false;
}

void Interface::async_hash(lt::storage_index_t, lt::piece_index_t index,
                            lt::span<lt::sha256_hash>, lt::disk_job_flags_t, Hash handler)
{
    lt::post(io_, [index, done = std::move(handler)] { done(index, {}, denied()); });
}

void Interface::async_hash2(lt::storage_index_t, lt::piece_index_t index, int,
                             lt::disk_job_flags_t, Hash2 handler)
{
    lt::post(io_, [index, done = std::move(handler)] { done(index, {}, denied()); });
}

void Interface::async_move_storage(lt::storage_index_t, std::string path, lt::move_flags_t, Move handler)
{
    lt::post(io_, [done = std::move(handler), path = std::move(path)] {
        done(lt::status_t::fatal_disk_error, path, denied());
    });
}

void Interface::async_delete_files(lt::storage_index_t, lt::remove_flags_t, Complete handler)
{
    lt::post(io_, [done = std::move(handler)] { done(denied()); });
}

void Interface::async_rename_file(lt::storage_index_t, lt::file_index_t index,
                                  std::string name, Rename handler)
{
    lt::post(io_, [done = std::move(handler), index, name = std::move(name)] {
        done(name, index, denied());
    });
}

void Interface::async_set_file_priority(lt::storage_index_t, Priorities, Update handler)
{
    lt::post(io_, [done = std::move(handler)] { done(denied(), {}); });
}
}
