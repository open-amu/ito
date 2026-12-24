// Reserve before reading. Keep the reservation through handoff to the
// peer's send queue. Only the serial worker uses whole-piece scratch.
#include "interface.hpp"
#include "verification.hpp"
#include <libtorrent/peer_request.hpp>
#include <boost/asio/error.hpp>
#include <cstring>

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
    std::unique_ptr<char[]> bytes_;

public:
    Block(std::shared_ptr<State> state, lt::peer_request request)
        : state_(std::move(state)), grant_(state_->upload().acquire(request.piece)), request_(request)
    {}

    ~Block() { if (grant_) state_->upload().release(); }
    void free_disk_buffer(char*) override { delete this; }
    bool allowed() const { return state_->upload().valid(grant_); }
    lt::disk_buffer_holder handoff()
    {
        return {*this, bytes_.get(), request_.length};
    }

    bool verify(Exchange& host, Layout const& layout, Jobs& jobs)
    {
        if (!allowed()) return false;
        auto const piece = request_.piece;
        if (piece < lt::piece_index_t{} || piece >= layout.end_piece()) return false;
        int const size = layout.piece_size(piece);
        if (request_.start < 0 || request_.length <= 0 || request_.length > ITO_LT_BLOCK
            || request_.start > size - request_.length) return false;
        auto cached = state_->upload().lookup(grant_, piece);
        if (!cached) return false;
        state_->statistics().upload(!cached->verified.empty());
        if (cached->verified.empty() && !fill(host, layout, jobs, cached, size)) return false;
        bytes_ = std::make_unique<char[]>(request_.length);
        std::memcpy(bytes_.get(), cached->verified.data() + request_.start, request_.length);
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

void Interface::upload(lt::storage_index_t storage, lt::peer_request const& request, Read handler)
{
    auto block = std::make_unique<Block>(state_, request);
    // libtorrent explicitly permits immediate completion. Backpressure
    // never posts another job, consumes a playback slot or fails the session.
    if (!block->allowed()) return handler({}, rejected());
    auto pending = std::make_shared<std::unique_ptr<Block>>(std::move(block));
    jobs_.submit(storage, {Work::upload,
        [pending, &jobs = jobs_](Exchange& host, Layout const& layout) {
            return (*pending)->verify(host, layout, jobs);
        },
        [pending, handler = std::move(handler)](lt::storage_error const& error) {
            if (error || !(*pending)->allowed()) {
                // The worker may still own the transfer closure after
                // posting this completion. Release the block explicitly
                // before the network thread observes the rejection.
                pending->reset();
                return handler({}, rejected());
            }
            handler(pending->release()->handoff(), {});
        }, {}});
}
}
