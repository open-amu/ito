// Read and hash share the host's verified read path. v1 covers the full
// piece including padding, v2 covers only the file's remaining payload.
#include "interface.hpp"
#include <libtorrent/hasher.hpp>
#include <libtorrent/peer_request.hpp>
#include <algorithm>

namespace ito::native::disk {
namespace {
constexpr int block = ITO_LT_BLOCK;
static_assert(block == lt::default_block_size);

// A successful read transfers exactly this one block to libtorrent. The
// holder can release it even after the session has been destroyed.
struct Buffer final : lt::buffer_allocator_interface {
    char bytes[block];
    void free_disk_buffer(char*) override { delete this; }
};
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

void Interface::async_read(lt::storage_index_t storage, lt::peer_request const& request,
                           Read handler, lt::disk_job_flags_t flags)
{
    if (flags & force_copy) return upload(storage, request, std::move(handler));
    // Leave the block uninitialized. A success needs the host to fill every
    // requested byte, and a failure hands libtorrent no buffer at all.
    auto result = std::make_shared<std::unique_ptr<Buffer>>(new Buffer);
    auto span = std::make_shared<Span>();
    span->request = request;
    span->target = (*result)->bytes;
    Job job{Work::read, {},
        [result, request, handler = std::move(handler)](lt::storage_error const& error) {
            if (error) return handler({}, error);
            auto* buffer = result->release();
            handler(lt::disk_buffer_holder(*buffer, buffer->bytes, request.length), {});
        }, {}};
    job.span = std::move(span);
    jobs_.submit(storage, std::move(job));
}

bool Interface::async_write(lt::storage_index_t storage, lt::peer_request const& request,
                             char const* bytes, std::shared_ptr<lt::disk_observer> observer,
                             Complete handler, lt::disk_job_flags_t flags)
{
    // libtorrent may reuse the write buffer immediately upon return. An
    // empty copy fails validation on the worker, as before.
    auto span = std::make_shared<Span>();
    span->request = request;
    span->flush = bool(flags & flush_piece);
    if (bytes && request.length > 0 && request.length <= block)
        span->bytes.assign(bytes, bytes + request.length);
    Job job{Work::write, {}, std::move(handler), std::move(observer)};
    job.span = std::move(span);
    return jobs_.submit(storage, std::move(job));
}

void Interface::async_hash(lt::storage_index_t storage, lt::piece_index_t piece,
    lt::span<lt::sha256_hash> v2, lt::disk_job_flags_t flags, Hash handler)
{
    auto digest = std::make_shared<lt::sha1_hash>();
    // The completion owns the output span until invoked on the network thread.
    jobs_.submit(storage, {Work::hash,
        [state = state_, &buffers = hashes_, digest, flags, piece, v2](Exchange& host, auto const& layout) {
            if (!layout.contains(piece)) return false;
            int const v1_size = flags & v1_hash ? layout.piece_size(piece) : 0;
            int const v2_size = v2.empty() ? 0 : layout.piece_size2(piece);
            if (!buffers.verify(host, layout.start(piece), v1_size, v2_size, v2, *digest))
                return false;
            if (v2_size > 0) state->proof().record(piece, v2);
            return !(flags & flush_piece) || host.flush();
        },
        [digest, piece, handler = std::move(handler)](lt::storage_error const& error) {
            handler(piece, *digest, error);
        }, {}});
}

void Interface::async_hash2(lt::storage_index_t storage, lt::piece_index_t piece, int offset,
                            lt::disk_job_flags_t, Hash2 handler)
{
    auto digest = std::make_shared<lt::sha256_hash>();
    jobs_.submit(storage, {Work::hash,
        [digest, piece, offset](Exchange& host, auto const& layout) {
            if (!layout.contains(piece) || offset < 0 || offset % block != 0
                || offset >= layout.piece_size2(piece)) return false;
            int const length = std::min(block, layout.piece_size2(piece) - offset);
            std::array<char, block> bytes;
            if (!host.read(layout.start(piece) + offset, length, bytes.data())) return false;
            *digest = lt::hasher256(bytes.data(), length).final();
            return true;
        },
        [digest, piece, handler = std::move(handler)](lt::storage_error const& error) {
            handler(piece, *digest, error);
        }, {}});
}

void Interface::async_clear_piece(lt::storage_index_t storage, lt::piece_index_t piece,
                                   std::function<void(lt::piece_index_t)> handler)
{
    jobs_.submit(storage, {Work::clear,
        [state = state_, piece](Exchange& host, auto const& layout) {
            if (!layout.contains(piece)) return false;
            state->upload().invalidate(piece);
            return host.clear(layout.start(piece), layout.piece_size(piece));
        },
        [piece, handler = std::move(handler)](auto const&) { handler(piece); }, {}});
}
}
