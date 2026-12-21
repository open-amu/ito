// Both host authorization and the worker queue use a short admission lock.
// No file operation or libtorrent callback runs under that lock.
#pragma once

#include "files.hpp"
#include "probe.hpp"
#include <libtorrent/disk_interface.hpp>
#include <libtorrent/io_context.hpp>
#include <condition_variable>
#include <deque>
#include <mutex>
#include <optional>
#include <thread>

namespace probe::disk {
using Priorities = lt::aux::vector<lt::download_priority_t, lt::file_index_t>;
enum class Access {
    uninstalled, waiting, checked, authorizing, ready, selected,
    cancelling, denied, close_failed
};
struct Rechecked {
    lt::info_hash_t hashes;
    Pieces pieces;
    lt::file_storage layout;
};
struct Session {
    std::mutex gate;
    std::condition_variable authorization;
    DiskSnapshot facts;
    std::unique_ptr<Files> files;
    std::unique_ptr<lt::file_storage> layout;
    Access access = Access::uninstalled;
    std::optional<Rechecked> rechecked;

    // Consume the single open attempt, even if it threw or lost to a seal.
    bool finish_authorization(std::unique_ptr<Files> candidate,
                              std::optional<Rechecked> proof = std::nullopt);
};

using Complete = std::function<void(lt::storage_error const&)>;
using Transfer = std::function<void(Files&, lt::file_storage const&, DiskSnapshot&)>;
enum class Work { read, write, clear, release, stop };
struct Job {
    Work kind;
    Transfer transfer;
    Complete complete;
    std::shared_ptr<lt::disk_observer> observer;
};

// One ordered worker per probe. Up to 64 data jobs including callbacks in
// transit, plus four fences and a dedicated stop slot. Fence overflow fails
// the trial synchronously. Shutdown drains accepted jobs and closes once.
class Jobs {
public:
    Jobs(lt::io_context&, std::shared_ptr<Session>);
    ~Jobs();
    bool submit(lt::storage_index_t, Job);
    void abort(bool wait);
private:
    void run();
    void perform(Job);
    lt::io_context& context_;
    lt::executor_work_guard<lt::io_context::executor_type> guard_;
    std::shared_ptr<Session> session_;
    std::condition_variable ready_;
    std::deque<Job> queue_;
    bool aborting_ = false;
    std::thread worker_;
};
}
