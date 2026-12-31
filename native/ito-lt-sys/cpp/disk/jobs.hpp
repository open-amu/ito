// One worker drains the bounded queue. Upload buffers carry separate
// permits through network delivery. Abort revokes the outstanding
// ticket, returns all completions to the network thread and joins on close.
#pragma once

#include "state.hpp"
#include "pressure.hpp"
#include <libtorrent/disk_interface.hpp>
#include <libtorrent/io_context.hpp>
#include <libtorrent/peer_request.hpp>
#include <deque>
#include <thread>
#include <vector>

namespace ito::native::disk {
using Complete = std::function<void(lt::storage_error const&)>;
using Transfer = std::function<bool(Exchange&, Layout const&)>;

// An ordinary block read or write. Queued neighbours in the same piece can
// share one host request, which succeeds or fails for every member. A write
// owns its copy. A read target belongs to the completion, which outlives
// the transfer.
struct Span {
    lt::peer_request request;
    std::vector<char> bytes;
    char* target = nullptr;
    bool flush = false;
};

struct Job {
    Work kind;
    Transfer transfer;
    Complete complete;
    std::shared_ptr<lt::disk_observer> observer;
    Statistics::Time admitted{};
    std::shared_ptr<Span> span{};
    bool preview = false;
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
    // Worker-only list of the members of one merged transfer. It keeps its
    // capacity between transfers. An upload filling its cache never uses it.
    std::vector<Segment> segments_;
    bool aborting_ = false;
    std::thread worker_;

    void enqueue(Job job, bool throttle);
    std::vector<Job> take();
    void run();
    void perform(std::vector<Job> batch);
    bool transfer(std::vector<Job>& batch);
public:
    Jobs(lt::io_context&, std::shared_ptr<State>);
    ~Jobs();
    DownloadPressure& pressure() const { return *pressure_; }
    bool submit(lt::storage_index_t, Job);
    bool copy_upload(lt::storage_index_t, Upload::Permission const&, lt::peer_request const&, char*);
    std::weak_ptr<Upload::Preview const> preload(lt::storage_index_t, Upload::Permission const&,
                                                std::vector<lt::peer_request> const&);
    // Only the worker filling an upload cache can yield, after each host read.
    void serve_foreground();
    void abort(bool wait);
};
}
