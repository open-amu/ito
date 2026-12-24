// Exercise the real callback and verifier without opening a socket or file.
#include "receiver.hpp"
#include "synthetic.hpp"
#include <libtorrent/create_torrent.hpp>
#include <libtorrent/peer_connection_handle.hpp>
#include <stdexcept>
#include <string>
#include <string_view>

namespace throughput {
namespace {
constexpr int block = lt::default_block_size;
constexpr int pieces = length / mib;
enum class Fault { none, missing, duplicate, outside, truncated, corrupt };

void exercise(lt::torrent_info const& metadata, Fault fault)
{
    Receiver receiver;
    lt::peer_connection_handle const connection{std::weak_ptr<lt::peer_connection>{}};
    auto peer = receiver.new_connection(connection);
    if (!peer) throw std::runtime_error("missing receiver callback");
    auto deliver = [&](int piece, int offset, char const* data, int size) {
        if (peer->on_piece({lt::piece_index_t{piece}, offset, block}, {data, size}))
            throw std::runtime_error("receiver consumed a block");
    };

    // Deliver blocks backwards. A recorder that simply appends in arrival
    // order must fail even the valid case. Reuse the scratch after each piece.
    std::string bytes(mib, '\0');
    for (int piece = pieces - 1; piece >= 0; --piece) {
        fill(bytes.data(), piece * mib, mib);
        if (fault == Fault::corrupt && piece == pieces - 1) bytes.back() ^= 1;
        for (int offset = mib - block; offset >= 0; offset -= block) {
            bool const last = piece == 0 && offset == 0;
            if (last && fault == Fault::missing) continue;
            int const size = last && fault == Fault::truncated ? block - 1 : block;
            deliver(piece, offset, bytes.data() + offset, size);
        }
    }
    // A complete, correct payload cannot excuse an additional bad callback.
    if (fault == Fault::duplicate) deliver(0, 0, bytes.data(), block);
    if (fault == Fault::outside) deliver(pieces, 0, bytes.data(), block);
    if (fault == Fault::none) return receiver.report(metadata);
    try {
        receiver.report(metadata);
    } catch (std::runtime_error const& error) {
        std::string_view const expected = fault == Fault::corrupt
            ? "incorrect received piece" : "incomplete memory receiver";
        if (error.what() == expected) return;
        throw;
    }
    throw std::runtime_error("receiver accepted invalid data");
}
}

int receiver_check()
{
    lt::file_storage files;
    files.add_file("sample.bin", length);
    lt::create_torrent torrent(files, mib, lt::create_torrent::v1_only);
    std::string bytes(mib, '\0');
    for (int i = 0; i < pieces; ++i) {
        fill(bytes.data(), i * mib, mib);
        torrent.set_hash(lt::piece_index_t{i}, lt::hasher(bytes.data(), mib).final());
    }
    auto const encoded = torrent.generate_buf();
    lt::torrent_info const metadata(encoded, lt::from_span);
    for (auto fault : {Fault::missing, Fault::duplicate, Fault::outside, Fault::truncated,
                       Fault::corrupt, Fault::none})
        exercise(metadata, fault);
    return 0;
}
}
