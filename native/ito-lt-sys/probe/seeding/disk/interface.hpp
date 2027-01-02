// One table with 100 distinct grants. Each storage index names a generation,
// so a late callback cannot address the replacement at that position.
#pragma once

#include "../disk.hpp"
#include "ito_lt.h"
#include <libtorrent/disk_interface.hpp>
#include <libtorrent/download_priority.hpp>
#include <libtorrent/io_context.hpp>
#include <libtorrent/peer_request.hpp>
#include <condition_variable>
#include <deque>
#include <mutex>
#include <sys/stat.h>
#include <thread>

namespace seeding::disk {
constexpr unsigned copies = std::tuple_size_v<decltype(DiskSnapshot::seeds)>;
constexpr int length = 2 * ITO_LT_BLOCK;
constexpr unsigned requests = 2 * copies;
constexpr lt::file_index_t file{0};
constexpr lt::piece_index_t piece{0};

enum class Phase { vacant, granted, attached, ready, stopped, detached };

struct Grant {
    unsigned index;
    std::filesystem::path payload;
    lt::sha1_hash topic;
    ito_lt_piece_hashes hashes{};
    struct stat identity{};
    lt::storage_index_t storage{};
};

struct Slot {
    Phase phase = Phase::vacant;
    std::shared_ptr<Grant const> grant;
};

struct State {
    std::mutex mutex;
    std::condition_variable wake;
    DiskSnapshot facts;
    std::array<Slot, copies> slots{};
    unsigned outstanding = 0, barriers = 0;
    lt::storage_index_t open_file{};
    bool installed = false, closing = false, joined = false;

    // Caller holds mutex. Invalid and obsolete storage tokens carry no
    // rights, even to retire a holder or to charge a denied read.
    Slot* find(lt::storage_index_t token)
    {
        auto& slot = slots[static_cast<uint32_t>(token) % copies];
        if (!slot.grant || slot.grant->storage != token || slot.phase == Phase::detached)
            return nullptr;
        return &slot;
    }
    bool current(unsigned index) const { return !closing && slots[index].phase == Phase::ready; }
    void release(unsigned index, bool buffer);
};

using Done = std::function<void()>;
using Read = std::function<void(lt::disk_buffer_holder, lt::storage_error const&)>;
using Priorities = lt::aux::vector<lt::download_priority_t, lt::file_index_t>;

struct Job {
    std::shared_ptr<Grant const> grant;
    int offset;
    Read read;
    Done barrier;
};

// Capacity includes the worker, posted results and any block held by
// the socket. Non-data barriers have a separate allowance of four per
// torrent across the session. A full barrier queue fails the experiment.
class Interface final : public lt::disk_interface {
    using Hash = std::function<void(lt::piece_index_t, lt::sha1_hash const&, lt::storage_error const&)>;
    using Hash2 = std::function<void(lt::piece_index_t, lt::sha256_hash const&, lt::storage_error const&)>;
    using Update = std::function<void(lt::storage_error const&, Priorities)>;
    using Check = std::function<void(lt::status_t, lt::storage_error const&)>;
    using Move = std::function<void(lt::status_t, std::string const&, lt::storage_error const&)>;
    using Rename = std::function<void(std::string const&, lt::file_index_t, lt::storage_error const&)>;
    using Complete = std::function<void(lt::storage_error const&)>;

public:
    Interface(lt::io_context&, std::shared_ptr<State>);
    ~Interface() override { abort(true); }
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
    void abort(bool wait) override;
    void submit_jobs() override {}
    void settings_updated() override {}

    void run();
    void perform(Job, bool);
    lt::io_context& io_;
    lt::executor_work_guard<lt::io_context::executor_type> guard_;
    std::shared_ptr<State> state_;
    std::deque<Job> queue_;
    std::thread worker_;
};
}
