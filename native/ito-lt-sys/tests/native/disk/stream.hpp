// Verify a whole logical piece before committing any digest. A later read
// must cover the blocks on both sides of the requested slice.
#pragma once

#include "fixture.hpp"
#include "layout.hpp"
#include "upload.hpp"
#include "../../../cpp/disk/block_proof.hpp"

namespace contract::disk {
inline void a_verified_piece_still_requires_the_full_reread_blocks()
{
    using ito::native::disk::BlockProof;
    auto const payload = 8 * 1024 * 1024 + 57;
    auto const size = payload + block - 57;
    std::vector<char> data(size, 'i');
    // Distinguish repeated or misplaced chunks from a complete copy.
    for (int at = 0; at < payload - block; at += block) {
        data[at] = static_cast<char>(at / block % 127);
    }
    std::fill(data.begin() + payload, data.end(), 0);
    auto const expected = lt::hasher(data.data(), size).final();
    auto const tail_digest = lt::hasher256(data.data() + payload - 57, 57).final();
    int read_bytes = 0;
    auto const read = [&](int start, int count, char* out) {
        verify(start >= 0 && start <= size - count && count > 0 && count <= ITO_LT_MAX_TRANSFER,
               "unbounded stream read");
        std::copy_n(data.data() + start, count, out);
        read_bytes += count;
        return true;
    };
    auto const v2 = [&](auto leaves) {
        return leaves.size() == size / block && leaves.back() == tail_digest;
    };
    BlockProof proof;
    verify(proof.scan(size, payload, &expected, v2, read) && read_bytes == size
           && proof.size() == size / block, "missing whole piece proof");
    std::vector<char> result;
    int const slice_start = block - 1;
    int const length = ITO_LT_MAX_TRANSFER + 3;
    verify(proof.copy(slice_start, length, read, result)
           && std::equal(result.begin(), result.end(), data.begin() + slice_start, data.begin() + slice_start + length),
           "cross-chunk delivery changed length or order");
    verify(proof.copy(size - 2, 2, read, result) && result == std::vector<char>(2, 0),
           "last two pad bytes");
    int const cut = size - block - 3;
    read_bytes = 0;
    verify(proof.copy(cut, 5, read, result) && result == std::vector<char>(5, 'i')
           && read_bytes == block * 2, "unchecked partial block");
    data[cut + 5] = 'X';
    result.clear();
    verify(!proof.copy(cut, 5, read, result) && result.empty() && proof.size() == 0,
           "changed byte outside the slice escaped verification");
    data[cut + 5] = 'i';
    verify(!proof.copy(cut, 5, read, result), "stale verification survived damage");
    data.back() = 'X';
    verify(!proof.scan(size, payload, nullptr, v2, read) && proof.size() == 0,
           "nonzero padding counted as a v2 leaf");
    data.back() = 0;
    auto wrong = expected;
    wrong[0] ^= 1;
    verify(!proof.scan(size, payload, &wrong, v2, read)
           && !proof.scan(size, payload, &expected, [](auto) { return false; }, read),
           "hybrid verification accepted only one hash");
    verify(!proof.scan(size, payload, &expected, v2, [](int, int, char*) { return false; })
           && !proof.copy(cut, 5, read, result), "failed pass issued a proof");
}

inline void odd_v1_blocks_reject_missing_duplicate_and_cancelled_bytes()
{
    using ito::native::disk::BlockProof;
    for (int const size : {1, block - 1, block, block + 1, 3 * block - 1}) {
        std::vector<char> bytes(size, 'v');
        auto const expected = lt::hasher(bytes.data(), size).final();
        auto const read = [&](int at, int count, char* out) {
            std::copy_n(bytes.data() + at, count, out);
            return true;
        };
        auto const no_v2 = [](auto) { return false; };
        BlockProof proof;
        std::vector<char> out;
        verify(!proof.scan(size, 0, nullptr, no_v2, read)
               && proof.scan(size, 0, &expected, no_v2, read), "v1 proof geometry");
        verify(!proof.copy(size, 1, read, out) && !proof.copy(-1, 1, read, out)
               && proof.copy(size - 1, 1, read, out) && out == std::vector<char>{'v'},
               "invalid final byte");
        out.clear();
        verify(!proof.copy(0, size, [](int, int, char*) { return false; }, out)
               && out.empty() && proof.size() == 0, "cancelled reread escaped");
    }
}

inline void large_uploads_reread_the_block_on_every_hit()
{
    int const width = 8 << 20;
    auto files = sized(width, 1);
    Fixture f(files);
    lt::create_torrent torrent(files, width, lt::create_torrent::v1_only);
    std::string data(width, 'x');
    torrent.set_hash(first, lt::hasher(data.data(), width).final());
    auto metadata = std::make_shared<lt::torrent_info>(torrent.generate_buf(), lt::from_span);
    auto& gate = f.host.upload();
    verify(gate.enable({metadata, {true}}), "missing large grant");
    int replies = 0;
    auto request = [&](bool ok) {
        f.disk->async_read(f.storage, {first, block + 1, 1}, [&, ok](auto buffer, auto error) {
            if (ok) verify(buffer && !error && buffer.data()[0] == 'x', "wrong data");
            else verify(!buffer && error, "damaged block delivered");
            ++replies;
        }, lt::disk_interface::force_copy);
    };
    request(true);
    for (int at = 0; at < width; at += ITO_LT_MAX_TRANSFER)
        f.supply(at, data.substr(at, ITO_LT_MAX_TRANSFER), ITO_LT_UPLOAD_READ);
    f.supply(block, data.substr(block, block), ITO_LT_UPLOAD_READ);
    f.next();
    request(true);
    f.supply(block, data.substr(block, block), ITO_LT_UPLOAD_READ);
    f.next();
    request(false);
    data[block] = 'y';
    f.supply(block, data.substr(block, block), ITO_LT_UPLOAD_READ);
    f.next();
    verify(replies == 3 && !gate.status().enabled && gate.status().suspect == 0
           && !gate.status().pending, "missing upload fault");
}
}
