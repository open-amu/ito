// Reserve before reading. Keep the reservation through handoff to the
// peer's send queue. Only the serial worker uses whole-piece scratch.
#include "interface.hpp"
#include "verification.hpp"
#include <libtorrent/peer_request.hpp>
#include <boost/asio/error.hpp>
#include <cstring>
#include <new>

namespace ito::native::disk {
namespace {
lt::storage_error rejected()
{
    return lt::storage_error(boost::asio::error::operation_aborted, lt::operation_t::file_read);
}

// A foreground write can invalidate the reservation on any turn, including
// after the last read. Never diagnose the superseded prefix as corruption.
bool fill(State& state, Jobs& jobs, Exchange& host, Layout const& layout,
          Upload::Permission const& held, std::shared_ptr<Upload::Piece> const& cached,
          Upload::Preview const* hint = nullptr)
{
    auto& upload = state.upload();
    auto const current = [&] { return upload.current(cached, hint); };
    if (!current()) return false;
    auto const piece = cached->index;
    int const size = layout.piece_size(piece);
    if (size > ITO_LT_CACHED_PIECE) {
        auto proof = std::make_unique<BlockProof>();
        auto const read = [&](int at, int count, char* data) {
            if (!current() || !host.read(layout.start(piece) + at, count, data, true)) return false;
            jobs.serve_foreground();
            return current();
        };
        if (!authenticate(*proof, *held->metadata, state.proof(), piece, read)) {
            if (!proof->failed() && current() && upload.valid(held)) upload.fault(piece, hint);
            return false;
        }
        return upload.publish(held, cached, {}, hint, std::move(proof));
    }
    std::vector<char> data(size);
    for (int offset = 0; offset < size; offset += ITO_LT_MAX_TRANSFER) {
        if (!current()) return false;
        int const count = std::min<int>(ITO_LT_MAX_TRANSFER, size - offset);
        if (!host.read(layout.start(piece) + offset, count, data.data() + offset, true)) {
            // A refused pin audit revokes this grant before the empty
            // reply. Only a failed read under a live grant implicates data.
            if (upload.valid(held)) upload.fault(piece, hint);
            return false;
        }
        jobs.serve_foreground();
    }
    if (!current()) return false;
    if (!verified(*held->metadata, state.proof(), piece, data.data(), size)) {
        upload.fault(piece, hint);
        return false;
    }
    return upload.publish(held, cached, std::move(data), hint);
}

class Block final : public lt::buffer_allocator_interface {
    std::shared_ptr<State> state_;
    Upload::Permission grant_;
    lt::peer_request request_;
    // Both paths fill exactly request_.length bytes before handoff.
    char bytes_[ITO_LT_BLOCK];

public:
    Block(std::shared_ptr<State> state, Upload::Permission grant, lt::peer_request request) noexcept
        : state_(std::move(state)), grant_(std::move(grant)), request_(request)
    {}

    Block(Block const&) = delete;
    Block& operator=(Block const&) = delete;
    ~Block() { state_->upload().release(); }
    void free_disk_buffer(char*) override { delete this; }
    bool allowed() const { return state_->upload().valid(grant_); }
    lt::disk_buffer_holder handoff()
    {
        return {*this, bytes_, request_.length};
    }

    bool cached(Jobs& jobs, lt::storage_index_t storage)
    {
        return jobs.copy_upload(storage, grant_, request_, bytes_);
    }

    bool verify(Exchange& host, Layout const& layout, Jobs& jobs)
    {
        if (!allowed() || !layout.contains(request_)) return false;
        auto cached = state_->upload().lookup(grant_, request_, bytes_);
        if (!cached) return false;
        state_->statistics().upload(cached->ready());
        if (!cached->verified.empty()) return true;
        if (!cached->ready() && !fill(*state_, jobs, host, layout, grant_, cached)) return false;
        if (!cached->proof) {
            std::memcpy(bytes_, cached->verified.data() + request_.start, request_.length);
            return true;
        }
        auto& upload = state_->upload();
        auto const read = [&](int at, int count, char* data) {
            return upload.current(cached)
                && host.read(layout.start(request_.piece) + at, count, data, true);
        };
        std::vector<char> result;
        if (!cached->proof->copy(request_.start, request_.length, read, result)) {
            if (cached->proof->failed()) upload.invalidate(request_.piece);
            else if (upload.current(cached) && allowed()) upload.fault(request_.piece);
            return false;
        }
        if (!upload.current(cached)) return false;
        std::memcpy(bytes_, result.data(), request_.length);
        return true;
    }
};
}

bool Jobs::copy_upload(lt::storage_index_t storage, Upload::Permission const& grant,
                       lt::peer_request const& request, char* bytes)
{
    // A dequeued write, clear or flush may still be in flight. Wait for
    // the last job's network completion before trusting a verified slice.
    std::lock_guard lock(gate_);
    return !aborting_ && state_->no_ordinary_jobs() && state_->attached(storage)
        && state_->checked() && state_->layout().contains(request)
        && state_->upload().copy(grant, request, bytes);
}

// Observe the validated queue synchronously. Never keep the connection,
// borrow its queue past this call or create an unsolicited send buffer.
std::weak_ptr<Upload::Preview const> Jobs::preload(lt::storage_index_t storage,
    Upload::Permission const& held, std::vector<lt::peer_request> const& requests)
{
    std::lock_guard lock(gate_);
    if (aborting_ || !state_->no_ordinary_jobs() || !state_->attached(storage)
        || !state_->checked()) return {};
    auto& upload = state_->upload();
    std::shared_ptr<Upload::Preview const> hint;
    try {
        hint = upload.preview(held, state_->layout(), requests);
        if (!hint) return {};
        Job job{Work::upload,
            [this, hint](Exchange& host, Layout const& layout) {
                return fill(*state_, *this, host, layout, hint->held, hint->entry.lock(), hint.get());
            }, {}, {}};
        // This job owns exactly one upload permit. It has no ordinary
        // completion, and is never a worker barrier for other verified hits.
        job.preview = true;
        enqueue(std::move(job), false);
    } catch (std::bad_alloc const&) {
        if (hint) upload.settle_preview(false);
        return {};
    }
    ready_.notify_one();
    return hint;
}

void Interface::upload(lt::storage_index_t storage, lt::peer_request const& request, Read handler)
{
    // libtorrent explicitly permits immediate completion. Backpressure
    // never posts another job, consumes a playback slot or fails the session.
    auto grant = state_->upload().acquire(request.piece);
    if (!grant) return handler({}, rejected());
    std::unique_ptr<Block> block(new (std::nothrow) Block(state_, std::move(grant), request));
    if (!block) {
        state_->upload().release();
        return handler({}, rejected());
    }
    auto complete = [handler = std::move(handler)](std::unique_ptr<Block>& pending, bool success) {
        if (!success || !pending->allowed()) {
            // Release before reporting rejection even if the worker
            // still owns the transfer closure after posting the result.
            pending.reset();
            return handler({}, rejected());
        }
        handler(pending.release()->handoff(), {});
    };
    if (block->cached(jobs_, storage)) {
        state_->statistics().upload(true);
        // Keep the same asynchronous handoff and revocation check.
        lt::post(context_, [block = std::move(block), complete = std::move(complete)]() mutable {
            complete(block, true);
        });
        return;
    }
    auto pending = std::make_shared<std::unique_ptr<Block>>(std::move(block));
    jobs_.submit(storage, {Work::upload,
        [pending, &jobs = jobs_](Exchange& host, Layout const& layout) {
            return (*pending)->verify(host, layout, jobs);
        },
        [pending, complete = std::move(complete)](lt::storage_error const& error) {
            complete(*pending, !error);
        }, {}});
}
}
