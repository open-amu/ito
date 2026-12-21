// Only the source ever creates fixture data. Each block depends on its
// absolute position, so stale pieces and reordered blocks change bytes.
#include "sample.hpp"
#include <libtorrent/create_torrent.hpp>
#include <libtorrent/hasher.hpp>
#include <fstream>
#include <string>

namespace throughput {
std::shared_ptr<lt::torrent_info> generate(int width)
{
    lt::file_storage files;
    files.add_file("sample.bin", length);
    lt::create_torrent torrent(files, width, lt::create_torrent::v1_only);
    torrent.set_creation_date(0);
    std::ofstream stream;
    stream.exceptions(std::ios::badbit | std::ios::failbit);
    stream.open("sample.bin", std::ios::binary);
    std::string piece(width, '\0');
    for (int start = 0; start < length; start += width) {
        for (int i = 0; i < width; ++i) {
            int const pos = start + i;
            piece[i] = static_cast<char>((pos + (pos >> 8) + (pos >> 16) + (pos >> 24)) % 251);
        }
        stream.write(piece.data(), width);
        torrent.set_hash(lt::piece_index_t{start / width}, lt::hasher(piece.data(), width).final());
    }
    stream.close();
    auto bytes = torrent.generate_buf();
    return std::make_shared<lt::torrent_info>(bytes, lt::from_span);
}
}
