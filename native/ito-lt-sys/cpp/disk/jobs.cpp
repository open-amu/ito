// Never wait for host I/O on the network thread. The guard keeps it alive
// until every accepted job, including a cancelled job, has posted a result.
#include "jobs.hpp"
#include <boost/asio/error.hpp>
#include <algorithm>
#include <cerrno>

namespace ito::native::disk {
namespace {
bool download(Work kind)
{
    return kind == Work::write || kind == Work::hash;
}

bool foreground(Work kind)
{
    return kind == Work::read || download(kind);
}

lt::storage_error failure(int code, Work kind)
{
    auto const operation = (kind == Work::read || kind == Work::hash) ? lt::operation_t::file_read
                                             : lt::operation_t::file_write;
    // The picker compares the category as well as the numeric value.
    if (code == ECANCELED) return lt::storage_error(boost::asio::error::operation_aborted, operation);
    return lt::storage_error(lt::error_code(code, lt::generic_category()), operation);
}
}

Jobs::Jobs(lt::io_context& context, std::shared_ptr<State> state)
    : context_(context), guard_(lt::make_work_guard(context)), state_(std::move(state)),
      worker_([this] { run(); }) {}

Jobs::~Jobs() { abort(true); }

bool Jobs::submit(lt::storage_index_t storage, Job job)
{
    auto const kind = job.kind;
    bool const upload = kind == Work::upload;
    bool const data = foreground(job.kind) || upload;
    bool throttle = false;
    int reason = 0;
    auto observer = std::move(job.observer);
    {
        std::lock_guard lock(gate_);
        if (aborting_ || state_->cancelled()) reason = ECANCELED;
        else if (state_->failed()) reason = EIO;
        else if (!state_->attached(storage) || (data && !state_->checked())) reason = EACCES;
        else if (!upload && !state_->begin(kind)) {
            // ReceiveGate intercepts full peer queues before the picker.
            // A direct excess write still owes its caller a cancellation.
            reason = kind == Work::write ? ECANCELED : ENOBUFS;
        } else {
            bool const transfer = download(job.kind);
            throttle = observer && pressure_->blocked();
            try {
                if (throttle) throttle = pressure_->subscribe(observer, JobBudget::writes);
                enqueue(std::move(job), throttle);
                if (transfer) pressure_->accepted();
            } catch (...) {
                if (!upload) state_->finish(kind, false);
                throw;
            }
        }
    }
    if (reason) {
        // Flush and clear have no error channel. A rejected fence poisons
        // this session before the callback can be mistaken for success.
        if (!upload && reason != ECANCELED) state_->fail();
        lt::post(context_, [done = std::move(job.complete), error = failure(reason, job.kind)] {
            done(error);
        });
        return false;
    }
    ready_.notify_one();
    return throttle;
}

// Called with the admission gate held.
void Jobs::enqueue(Job job, bool throttle)
{
    // Move past at most 32 trailing uploads. Neither normal I/O
    // nor uploads can pass an earlier clear or flush fence.
    auto at = queue_.end();
    if (foreground(job.kind)) {
        while (at != queue_.begin() && (at - 1)->kind == Work::upload) --at;
    }
    auto const queued = queue_.insert(at, std::move(job));
    queued->admitted = state_->statistics().admit(throttle);
}

void Jobs::abort(bool wait)
{
    {
        std::lock_guard lock(gate_);
        aborting_ = true;
    }
    state_->cancel();
    ready_.notify_one();
    if (wait && worker_.joinable()) worker_.join();
}

// Called with the admission gate held and a nonempty queue. Merge only the
// queue's head, so no job passes an earlier fence, clear or other kind. A
// malformed member is never merged, so it fails alone as before.
std::vector<Job> Jobs::take()
{
    std::vector<Job> batch;
    batch.push_back(std::move(queue_.front()));
    queue_.pop_front();
    auto const kind = batch.front().kind;
    auto const whole = [kind](Span const& span) {
        auto const& request = span.request;
        return request.length > 0 && request.start >= 0
            && (kind != Work::write || (request.start % ITO_LT_BLOCK == 0
                                        && span.bytes.size() == static_cast<size_t>(request.length)));
    };
    if (!batch.front().span || !whole(*batch.front().span)) return batch;
    int64_t total = batch.front().span->request.length;
    while (!queue_.empty()) {
        auto const& next = queue_.front();
        if (next.kind != kind || !next.span || !whole(*next.span)) break;
        auto const& last = batch.back().span->request;
        auto const& request = next.span->request;
        if (request.piece != last.piece || request.start != int64_t{last.start} + last.length
            || total + request.length > ITO_LT_MAX_TRANSFER) break;
        // A write request starts on a block. End the batch at a short block
        // or a piece flush, so a merged write keeps both properties.
        if (kind == Work::write && (last.length != ITO_LT_BLOCK || batch.back().span->flush)) break;
        total += request.length;
        batch.push_back(std::move(queue_.front()));
        queue_.pop_front();
    }
    return batch;
}

void Jobs::run()
{
    for (;;) {
        std::unique_lock lock(gate_);
        ready_.wait(lock, [&] { return aborting_ || !queue_.empty(); });
        if (queue_.empty()) break;
        auto batch = take();
        lock.unlock();
        perform(std::move(batch));
    }
    guard_.reset();
}

void Jobs::serve_foreground()
{
    // The worker and its outstanding exchange are unique. Only ordinary
    // transfers may run here, so this never recurses into another upload.
    std::unique_lock lock(gate_);
    // Bound this turn even if the owner keeps submitting new work.
    auto remaining = queue_.size();
    while (remaining && foreground(queue_.front().kind)) {
        auto batch = take();
        remaining -= std::min(remaining, batch.size());
        lock.unlock();
        perform(std::move(batch));
        lock.lock();
    }
}

// Validate every member before the first host request. A merged range is
// one request, so a failure cannot expose bytes from a later member. The
// host copies straight from or into each member's own buffer.
bool Jobs::transfer(std::vector<Job>& batch)
{
    auto& host = state_->exchange();
    auto const& layout = state_->layout();
    auto const& first = batch.front();
    if (!first.span) return first.transfer(host, layout);
    auto const& start = first.span->request;
    int64_t total = 0;
    bool flush = false;
    segments_.clear();
    for (auto& job : batch) {
        auto& span = *job.span;
        auto const& request = span.request;
        if (job.kind != first.kind || !layout.contains(request) || request.piece != start.piece
            || request.start != start.start + total) return false;
        if (job.kind == Work::write
            && (request.start % ITO_LT_BLOCK != 0 || span.bytes.size() != static_cast<size_t>(request.length)))
            return false;
        if (job.kind == Work::read && !span.target) return false;
        total += request.length;
        flush = flush || span.flush;
        auto* bytes = job.kind == Work::write ? span.bytes.data() : span.target;
        segments_.push_back({bytes, static_cast<uint32_t>(request.length)});
    }
    if (total > ITO_LT_MAX_TRANSFER) return false;
    auto const offset = layout.start(start.piece) + start.start;
    if (first.kind == Work::write) {
        state_->upload().invalidate(start.piece);
        return host.write(offset, segments_) && (!flush || host.flush());
    }
    return host.read(offset, segments_);
}

void Jobs::perform(std::vector<Job> batch)
{
    auto const kind = batch.front().kind;
    for (auto const& job : batch) state_->statistics().start(job.admitted);
    lt::storage_error error;
    try {
        if (state_->cancelled()) error = failure(ECANCELED, kind);
        else if (state_->failed() || !transfer(batch))
            error = failure(state_->cancelled() ? ECANCELED : EIO, kind);
    } catch (...) {
        error = failure(EIO, kind);
    }
    if (kind != Work::upload && error && error.ec != boost::asio::error::operation_aborted) state_->fail();
    for (auto& job : batch) {
        lt::post(context_, [state = state_, error, kind, done = std::move(job.complete), pressure = pressure_] {
            done(error);
            if (download(kind)) {
                pressure->completed(state->cancelled() || state->failed());
                if (!pressure->blocked()) state->statistics().drained();
            }
            if (kind != Work::upload) state->finish(kind, !error && kind == Work::clear);
        });
    }
}
}
