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

bool valid(Layout const& layout, lt::piece_index_t piece)
{
    return piece >= lt::piece_index_t{} && piece < layout.end_piece();
}

bool valid(Layout const& layout, lt::peer_request const& request)
{
    return valid(layout, request.piece) && request.length > 0 && request.length <= block
        && request.start >= 0 && request.start <= layout.piece_size(request.piece) - request.length;
}
}

void Interface::async_read(lt::storage_index_t storage, lt::peer_request const& request,
                           Read handler, lt::disk_job_flags_t flags)
{
    if (flags & force_copy) return upload(storage, request, std::move(handler));
    auto result = std::make_shared<std::unique_ptr<Buffer>>();
    jobs_.submit(storage, {Work::read,
        [result, request](Exchange& host, auto const& layout) {
            if (!valid(layout, request)) return false;
            *result = std::make_unique<Buffer>();
            return host.read(layout.start(request.piece) + request.start,
                             request.length, (*result)->bytes);
        },
        [result, request, handler = std::move(handler)](lt::storage_error const& error) {
            if (error) return handler({}, error);
            auto* buffer = result->release();
            handler(lt::disk_buffer_holder(*buffer, buffer->bytes, request.length), {});
        }, {}});
}

bool Interface::async_write(lt::storage_index_t storage, lt::peer_request const& request,
                             char const* bytes, std::shared_ptr<lt::disk_observer> observer,
                             Complete handler, lt::disk_job_flags_t flags)
{
    // libtorrent may reuse the write buffer immediately upon return.
    std::vector<char> copy;
    if (bytes && request.length > 0 && request.length <= block)
        copy.assign(bytes, bytes + request.length);
    return jobs_.submit(storage, {Work::write,
        [state = state_, request, flags, copy = std::move(copy)](Exchange& host, auto const& layout) {
            if (copy.empty() || !valid(layout, request) || request.start % block != 0) return false;
            state->upload().invalidate(request.piece);
            return host.write(layout.start(request.piece) + request.start, request.length, copy.data())
                && (!(flags & flush_piece) || host.flush());
        }, std::move(handler), std::move(observer)});
}

void Interface::async_hash(lt::storage_index_t storage, lt::piece_index_t piece,
    lt::span<lt::sha256_hash> v2, lt::disk_job_flags_t flags, Hash handler)
{
    auto digest = std::make_shared<lt::sha1_hash>();
    // The completion owns the output span until invoked on the network thread.
    jobs_.submit(storage, {Work::hash,
        [state = state_, digest, flags, piece, v2](Exchange& host, auto const& layout) {
            if (!valid(layout, piece)) return false;
            int const v1_size = flags & v1_hash ? layout.piece_size(piece) : 0;
            int const v2_size = v2.empty() ? 0 : layout.piece_size2(piece);
            int const size = std::max(v1_size, v2_size);
            if (size <= 0 || (!v2.empty() && v2_size <= 0)
                || v2.size() < (v2_size + block - 1) / block) return false;
            std::array<char, block> bytes;
            lt::hasher hash;
            for (int offset = 0; offset < size; offset += block) {
                int const length = std::min(block, size - offset);
                if (!host.read(layout.start(piece) + offset, length, bytes.data())) return false;
                if (offset < v1_size) hash.update(bytes.data(), std::min(block, v1_size - offset));
                if (offset < v2_size) {
                    int const n = std::min(block, v2_size - offset);
                    v2[offset / block] = lt::hasher256(bytes.data(), n).final();
                }
            }
            if (v1_size > 0) *digest = hash.final();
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
            if (!valid(layout, piece) || offset < 0 || offset % block != 0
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
            if (!valid(layout, piece)) return false;
            state->upload().invalidate(piece);
            return host.clear(layout.start(piece), layout.piece_size(piece));
        },
        [piece, handler = std::move(handler)](auto const&) { handler(piece); }, {}});
}
}
