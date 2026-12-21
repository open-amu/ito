// The interface owns one bounded queue and one worker. Budget one maximum-sized
// piece, its hash, eight playback reads and four fences. Uploads
// carry a separate permit for each of 32 blocks. Abort revokes the outstanding
// ticket, returns all completions to the network thread and joins on close.
#pragma once

#include "state.hpp"
#include "pressure.hpp"
#include <libtorrent/disk_interface.hpp>
#include <libtorrent/io_context.hpp>
#include <deque>
#include <thread>

namespace ito::native::disk {
using Complete = std::function<void(lt::storage_error const&)>;
using Transfer = std::function<bool(Exchange&, Layout const&)>;
enum class Work { read, write, hash, clear, flush, upload };
struct Job {
    Work kind;
    Transfer transfer;
    Complete complete;
    std::shared_ptr<lt::disk_observer> observer;
};

class Jobs {
    lt::io_context& context_;
    lt::executor_work_guard<lt::io_context::executor_type> guard_;
    std::shared_ptr<State> state_;
    std::mutex gate_;
    std::condition_variable ready_;
    std::deque<Job> queue_;
    // Posted callbacks can outlive Jobs. Waiters never own the connection.
    std::shared_ptr<DownloadPressure> pressure_ = std::make_shared<DownloadPressure>();
    bool aborting_ = false;
    std::thread worker_;

    void enqueue(Job job);
    void run();
    void perform(Job job);
public:
    Jobs(lt::io_context&, std::shared_ptr<State>);
    ~Jobs();
    bool submit(lt::storage_index_t, Job);
    // Only the worker filling an upload cache can yield between host reads.
    void serve_foreground();
    void abort(bool wait);
};
}
