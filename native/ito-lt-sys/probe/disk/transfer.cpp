// The network thread copies write buffers before returning. Read buffers move
// to a libtorrent holder. Hashes are computed from the actual persisted slices.
#include "interface.hpp"
#include "../../cpp/disk/leaf.hpp"
#include <libtorrent/hasher.hpp>
#include <algorithm>
#include <array>
#include <cerrno>
#include <stdexcept>

namespace probe::disk {
namespace {
constexpr int block = lt::default_block_size;

// A successful read transfers exactly one allocation to the holder. This
// allocator has no dependency on an already retired torrent or disk worker.
struct Buffer final : lt::buffer_allocator_interface {
    char bytes[block];
    void free_disk_buffer(char*) override { delete this; }
};

void check_piece(lt::piece_index_t piece, lt::file_storage const& layout)
{
    if (piece < lt::piece_index_t{} || piece >= layout.end_piece())
        throw std::invalid_argument("invalid piece index");
}
}

void Interface::async_read(lt::storage_index_t storage, lt::peer_request const& request,
                           Read handler, lt::disk_job_flags_t)
{
    auto result = std::make_shared<std::unique_ptr<Buffer>>();
    jobs_.submit(storage, {Work::read,
        [result, request](Files& files, auto const& layout, DiskSnapshot& delta) {
            *result = std::make_unique<Buffer>();
            files.read(layout, request, (*result)->bytes);
            ++delta.reads;
        },
        [result, request, handler = std::move(handler)](lt::storage_error const& error) {
            if (error) return handler({}, error);
            auto* buffer = result->release();
            handler(lt::disk_buffer_holder(*buffer, buffer->bytes, request.length), {});
        }, {}});
}

bool Interface::async_write(lt::storage_index_t storage, lt::peer_request const& request,
                             char const* bytes, std::shared_ptr<lt::disk_observer> observer,
                             Complete handler, lt::disk_job_flags_t)
{
    if (!bytes || request.length <= 0 || request.length > block) {
        lt::post(context_, [handler = std::move(handler)] {
            handler(lt::storage_error(lt::error_code(EINVAL, lt::generic_category())));
        });
        return false;
    }
    return jobs_.submit(storage, {Work::write,
        [request, copy = std::vector<char>(bytes, bytes + request.length)]
        (Files& files, auto const& layout, DiskSnapshot& delta) {
            auto counts = files.write(layout, request, copy.data());
            delta.payload_bytes = counts.payload;
            delta.boundary_bytes = counts.boundary;
            ++delta.writes;
        }, std::move(handler), std::move(observer)});
}

void Interface::async_hash(lt::storage_index_t storage, lt::piece_index_t piece,
    lt::span<lt::sha256_hash> v2, lt::disk_job_flags_t flags, Hash handler)
{
    auto digest = std::make_shared<lt::sha1_hash>();
    // libtorrent's completion owns the memory underlying this span until invoked.
    jobs_.submit(storage, {Work::read,
        [digest, flags, piece, v2](Files& files, auto const& layout, DiskSnapshot& delta) {
            check_piece(piece, layout);
            int const v1_size = (flags & v1_hash) ? layout.piece_size(piece) : 0;
            int const v2_size = v2.empty() ? 0 : layout.piece_size2(piece);
            if (v2.size() < (v2_size + block - 1) / block)
                throw std::invalid_argument("short v2 hash span");
            std::array<char, block> bytes;
            lt::hasher hash;
            for (int offset = 0; offset < std::max(v1_size, v2_size); offset += block) {
                int const length = std::min(block, std::max(v1_size, v2_size) - offset);
                files.read(layout, {piece, offset, length}, bytes.data());
                if (offset < v1_size) hash.update(bytes.data(), std::min(block, v1_size - offset));
                if (offset < v2_size) {
                    int const n = std::min(block, v2_size - offset);
                    if (!ito::native::disk::v2_leaf(bytes.data(), n, v2[offset / block]))
                        throw std::runtime_error("v2 leaf failed");
                    ++delta.v2_hashes;
                }
            }
            if (v1_size > 0) {
                *digest = hash.final();
                ++delta.v1_hashes;
            }
            if ((flags & flush_piece) && !files.flush())
                throw std::system_error(EIO, std::generic_category());
        },
        [digest, piece, handler = std::move(handler)](lt::storage_error const& error) {
            handler(piece, *digest, error);
        }, {}});
}

void Interface::async_hash2(lt::storage_index_t storage, lt::piece_index_t piece, int offset,
                            lt::disk_job_flags_t, Hash2 handler)
{
    auto digest = std::make_shared<lt::sha256_hash>();
    jobs_.submit(storage, {Work::read,
        [digest, piece, offset](Files& files, auto const& layout, DiskSnapshot& delta) {
            check_piece(piece, layout);
            if (offset < 0 || offset % block != 0 || offset >= layout.piece_size2(piece))
                throw std::invalid_argument("invalid v2 block offset");
            int const length = std::min(block, layout.piece_size2(piece) - offset);
            std::array<char, block> bytes;
            files.read(layout, {piece, offset, length}, bytes.data());
            if (!ito::native::disk::v2_leaf(bytes.data(), length, *digest))
                throw std::runtime_error("v2 leaf failed");
            ++delta.v2_hashes;
        },
        [digest, piece, handler = std::move(handler)](lt::storage_error const& error) {
            handler(piece, *digest, error);
        }, {}});
}
}
