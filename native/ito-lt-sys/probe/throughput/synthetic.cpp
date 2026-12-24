// Immutable, single-torrent seed. The network strand owns the synthetic
// disk. Each accepted read transfers one <=16 KiB allocation to libtorrent,
// released with its last buffer holder. No path is opened by these jobs.
#include "synthetic.hpp"
#include <libtorrent/disk_interface.hpp>
#include <libtorrent/peer_request.hpp>
#include <cerrno>
#include <stdexcept>

namespace throughput {
namespace {
using namespace lt;
using Done = std::function<void()>;
using Complete = std::function<void(storage_error const&)>;
using Read = std::function<void(disk_buffer_holder, storage_error const&)>;
using Hash = std::function<void(piece_index_t, sha1_hash const&, storage_error const&)>;
using Hash2 = std::function<void(piece_index_t, sha256_hash const&, storage_error const&)>;
using Priorities = aux::vector<download_priority_t, file_index_t>;
using Update = std::function<void(storage_error const&, Priorities)>;
using Check = std::function<void(status_t, storage_error const&)>;
using Move = std::function<void(status_t, std::string const&, storage_error const&)>;
using Rename = std::function<void(std::string const&, file_index_t, storage_error const&)>;

storage_error denied()
{
    return storage_error(error_code(EROFS, generic_category()), operation_t::file_write);
}

class Seed final : public disk_interface, public buffer_allocator_interface {
    io_context& context_;
    std::shared_ptr<torrent_info const> metadata_;

public:
    Seed(io_context& context, std::shared_ptr<torrent_info const> metadata)
        : context_(context), metadata_(std::move(metadata)) {}

    storage_holder new_torrent(storage_params const& params, std::shared_ptr<void> const&) override
    {
        if (params.info_hash != metadata_->info_hashes().v1)
            throw std::runtime_error("unexpected source");
        return {storage_index_t{}, *this};
    }

    void async_read(storage_index_t, peer_request const& request, Read done, disk_job_flags_t) override
    {
        post(context_, [this, request, done = std::move(done)] {
            if (request.piece < piece_index_t{} || request.piece > metadata_->last_piece()
                || request.length <= 0 || request.length > default_block_size || request.start < 0
                || request.start > metadata_->piece_size(request.piece) - request.length) {
                done({}, denied());
                return;
            }
            std::uint64_t const offset = static_cast<int>(request.piece)
                * std::uint64_t(metadata_->piece_length()) + request.start;
            char* bytes = new char[request.length];
            disk_buffer_holder block(*this, bytes, request.length);
            fill(bytes, offset, request.length);
            done(std::move(block), {});
        });
    }

    void free_disk_buffer(char* block) override { delete[] block; }

    void async_hash(storage_index_t, piece_index_t piece, span<sha256_hash>,
                    disk_job_flags_t, Hash done) override
    {
        post(context_, [this, piece, done = std::move(done)] {
            if (piece < piece_index_t{} || piece > metadata_->last_piece()) done(piece, {}, denied());
            else done(piece, metadata_->hash_for_piece(piece), {});
        });
    }

    void async_hash2(storage_index_t, piece_index_t piece, int, disk_job_flags_t, Hash2 done) override
    {
        post(context_, [piece, done = std::move(done)] { done(piece, {}, denied()); });
    }

    void async_check_files(storage_index_t, add_torrent_params const*,
                           aux::vector<std::string, file_index_t>, Check done) override
    {
        post(context_, [done = std::move(done)] { done(status_t::no_error, {}); });
    }

    bool async_write(storage_index_t, peer_request const&, char const*, std::shared_ptr<disk_observer>,
                     Complete done, disk_job_flags_t) override
    {
        post(context_, [done = std::move(done)] { done(denied()); });
        return false;
    }

    void async_move_storage(storage_index_t, std::string path, move_flags_t, Move done) override
    {
        post(context_, [done = std::move(done), path = std::move(path)] {
            done(status_t::fatal_disk_error, path, denied());
        });
    }

    void async_delete_files(storage_index_t, remove_flags_t, Complete done) override
    {
        post(context_, [done = std::move(done)] { done(denied()); });
    }

    void async_rename_file(storage_index_t, file_index_t file, std::string name, Rename done) override
    {
        post(context_, [done = std::move(done), file, name = std::move(name)] {
            done(name, file, denied());
        });
    }

    void async_set_file_priority(storage_index_t, Priorities priorities, Update done) override
    {
        post(context_, [done = std::move(done), priorities = std::move(priorities)]() mutable {
            done(denied(), std::move(priorities));
        });
    }

    void async_clear_piece(storage_index_t, piece_index_t piece,
                           std::function<void(piece_index_t)> done) override
    {
        post(context_, [piece, done = std::move(done)] { done(piece); });
    }

    void async_stop_torrent(storage_index_t, Done done) override
    {
        if (done) post(context_, std::move(done));
    }

    void async_release_files(storage_index_t, Done done) override
    {
        if (done) post(context_, std::move(done));
    }

    void remove_torrent(storage_index_t) override {}
    void update_stats_counters(counters&) const override {}
    std::vector<open_file_state> get_status(storage_index_t) const override { return {}; }
    void abort(bool) override {}
    void submit_jobs() override {}
    void settings_updated() override {}
};
}

lt::disk_io_constructor_type synthetic(std::shared_ptr<lt::torrent_info const> source)
{
    return [source = std::move(source)](lt::io_context& context, lt::settings_interface const&,
                                        lt::counters&) {
        return std::make_unique<Seed>(context, source);
    };
}
}
