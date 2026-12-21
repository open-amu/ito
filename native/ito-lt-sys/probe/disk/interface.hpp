// Session-specific adapter. Paths are never interpreted, renamed or removed.
#pragma once

#include "jobs.hpp"

namespace probe::disk {
class Interface final : public lt::disk_interface {
    using Read = std::function<void(lt::disk_buffer_holder, lt::storage_error const&)>;
    using Hash = std::function<void(lt::piece_index_t, lt::sha1_hash const&, lt::storage_error const&)>;
    using Hash2 = std::function<void(lt::piece_index_t, lt::sha256_hash const&, lt::storage_error const&)>;
    using Update = std::function<void(lt::storage_error const&, Priorities)>;
    using Check = std::function<void(lt::status_t, lt::storage_error const&)>;
    using Move = std::function<void(lt::status_t, std::string const&, lt::storage_error const&)>;
    using Rename = std::function<void(std::string const&, lt::file_index_t, lt::storage_error const&)>;
    using Done = std::function<void()>;
public:
    Interface(lt::io_context& context, std::shared_ptr<Session> session)
        : context_(context), session_(std::move(session)), jobs_(context, session_) {}
private:
    lt::storage_holder new_torrent(lt::storage_params const&, std::shared_ptr<void> const&) override;
    void remove_torrent(lt::storage_index_t) override;
    void async_read(lt::storage_index_t, lt::peer_request const&, Read, lt::disk_job_flags_t) override;
    bool async_write(lt::storage_index_t, lt::peer_request const&, char const*,
                     std::shared_ptr<lt::disk_observer>, Complete, lt::disk_job_flags_t) override;
    void async_hash(lt::storage_index_t, lt::piece_index_t, lt::span<lt::sha256_hash>,
                    lt::disk_job_flags_t, Hash) override;
    void async_hash2(lt::storage_index_t, lt::piece_index_t, int, lt::disk_job_flags_t, Hash2) override;
    void async_move_storage(lt::storage_index_t, std::string, lt::move_flags_t, Move) override;
    void async_release_files(lt::storage_index_t, Done) override;
    void async_check_files(lt::storage_index_t, lt::add_torrent_params const*,
                           lt::aux::vector<std::string, lt::file_index_t>, Check) override;
    void async_stop_torrent(lt::storage_index_t, Done) override;
    void async_rename_file(lt::storage_index_t, lt::file_index_t, std::string, Rename) override;
    void async_delete_files(lt::storage_index_t, lt::remove_flags_t, Complete) override;
    void async_set_file_priority(lt::storage_index_t, Priorities, Update) override;
    void async_clear_piece(lt::storage_index_t, lt::piece_index_t,
                           std::function<void(lt::piece_index_t)>) override;
    void update_stats_counters(lt::counters&) const override {}
    std::vector<lt::open_file_state> get_status(lt::storage_index_t) const override;
    void abort(bool wait) override { jobs_.abort(wait); }
    void submit_jobs() override {}
    void settings_updated() override {}

    lt::io_context& context_;
    std::shared_ptr<Session> session_;
    Jobs jobs_;
};
}
