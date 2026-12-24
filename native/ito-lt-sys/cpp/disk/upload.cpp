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
        auto const piece = request_.piece;
        int const size = layout.piece_size(piece);
        auto cached = state_->upload().lookup(grant_, piece);
        if (!cached) return false;
        state_->statistics().upload(!cached->verified.empty());
        if (cached->verified.empty() && !fill(host, layout, jobs, cached, size)) return false;
        std::memcpy(bytes_, cached->verified.data() + request_.start, request_.length);
        return true;
    }

private:
    // Foreground work runs after every host read, the last one included,
    // so a write that raced any read interrupts the fill before hashing.
    bool fill(Exchange& host, Layout const& layout, Jobs& jobs,
              std::shared_ptr<Upload::Piece> const& cached, int size)
    {
        auto const piece = cached->index;
        std::vector<char> data(size);
        for (int offset = 0; offset < size; offset += ITO_LT_MAX_TRANSFER) {
            if (!state_->upload().current(cached)) return false;
            int const count = std::min<int>(ITO_LT_MAX_TRANSFER, size - offset);
            if (!host.read(layout.start(piece) + offset, count, data.data() + offset, true)) {
                state_->upload().fault(piece);
                return false;
            }
            jobs.serve_foreground();
        }
        if (!state_->upload().current(cached)) return false;
        if (!verified(*grant_->metadata, state_->proof(), piece, data.data(), size)) {
            state_->upload().fault(piece);
            return false;
        }
        cached->verified = std::move(data);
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
    return !aborting_ && state_->worker_idle() && state_->attached(storage)
        && state_->checked() && state_->layout().contains(request)
        && state_->upload().copy(grant, request, bytes);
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
