// Install the generated prefixes on a socket-free session. Return actual
// decisions only after the session has read back the entire filter.
#include "../../cpp/session/offline.hpp"
#include <libtorrent/torrent_info.hpp>
#include <cstdio>
#include <iostream>
#include <stdexcept>
#include <string>
#include <vector>
#ifdef _WIN32
#include <fcntl.h>
#include <io.h>
#endif

namespace {
// Use the original bytes and qBittorrent's default limits. The span
// constructor enforces the decoder limits but not the file size limit.
int inspect()
{
#ifdef _WIN32
    if (_setmode(_fileno(stdin), _O_BINARY) == -1) return 2;
#endif
    lt::load_torrent_limits limits;
    limits.max_buffer_size = 100 * 1024 * 1024;
    limits.max_decode_tokens = 10000000;
    if (std::fseek(stdin, 0, SEEK_END) != 0) return 2;
    auto const size = std::ftell(stdin);
    if (size < 0 || std::fseek(stdin, 0, SEEK_SET) != 0) return 2;
    if (size > limits.max_buffer_size) {
        std::cout << "limit\n";
        return 0;
    }
    std::vector<char> bytes(static_cast<std::size_t>(size));
    if (std::fread(bytes.data(), 1, bytes.size(), stdin) != bytes.size()) return 2;
    try {
        lt::torrent_info const info(bytes, limits, lt::from_span);
        auto const hashes = info.info_hashes();
        std::cout << hashes.has_v1() << ' ' << hashes.has_v2() << ' '
                  << info.piece_length() << ' ' << info.num_pieces() << ' '
                  << info.num_files() << '\n';
    } catch (lt::system_error const&) {
        std::cout << "rejected\n";
    }
    return 0;
}

lt::address address()
{
    std::string token;
    if (!(std::cin >> token)) throw std::runtime_error("missing address");
    return lt::make_address(token);
}

// ip_filter consumes inclusive endpoints. Refuse a malformed prefix instead
// of silently broadening it while filling the host bits.
template <typename Address>
Address last(Address const& first, unsigned length)
{
    auto bytes = first.to_bytes();
    auto const width = bytes.size() * 8;
    if (length > width) throw std::runtime_error("invalid prefix");
    for (unsigned bit = length; bit < width; ++bit) {
        auto const mask = static_cast<unsigned char>(0x80u >> (bit % 8));
        auto& octet = bytes[bit / 8];
        if (octet & mask) throw std::runtime_error("unaligned prefix");
        octet |= mask;
    }
    return Address(bytes);
}

lt::ip_filter read_rules()
{
    lt::ip_filter rules;
    unsigned count = 0;
    if (!(std::cin >> count) || !count) throw std::runtime_error("missing table");
    for (unsigned i = 0; i < count; ++i) {
        auto const first = address();
        unsigned length = 0;
        bool global = false;
        if (!(std::cin >> length >> global)) throw std::runtime_error("incomplete rule");
        lt::address const end = first.is_v4()
            ? lt::address(last(first.to_v4(), length))
            : lt::address(last(first.to_v6(), length));
        rules.add_rule(first, end, global ? 0 : lt::ip_filter::blocked);
    }
    return rules;
}
}

int main(int argc, char** argv)
try {
    if (argc == 2 && std::string(argv[1]) == "--inspect") return inspect();
    if (argc != 1) return 2;
    auto const rules = read_rules();
    lt::session session(ito::native::offline_settings(64));
    session.set_ip_filter(rules);
    auto const observed = session.get_ip_filter();
    if (session.is_listening() || !session.get_torrents().empty()) return 2;

    unsigned queries = 0;
    if (!(std::cin >> queries) || !queries) return 2;
    std::string result;
    for (unsigned i = 0; i < queries; ++i)
        result.push_back(observed.access(address()) ? '0' : '1');
    if (!(std::cin >> std::ws).eof()) return 2;
    std::cout << result << std::endl;
    return 0;
}
catch (std::exception const&) {
    std::cerr << "invalid address fixture or failed session readback\n";
    return 2;
}
