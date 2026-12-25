// Advertise a port only after the loopback listener and promised pieces are ready.
// The supervisor owns stdin and closes it to release the session and its handles.
#include "burst.hpp"
#include "layout.hpp"
#include "network.hpp"
#include "receiver.hpp"
#include "source.hpp"

#include <libtorrent/add_torrent_params.hpp>
#include <libtorrent/magnet_uri.hpp>
#include <libtorrent/session.hpp>
#include <libtorrent/torrent_info.hpp>
#include <libtorrent/torrent_status.hpp>

#include <iostream>
#include <memory>
#include <stdexcept>
#include <string>
#include <string_view>
#include <vector>

namespace {

// This piece lies entirely inside b.bin in all three layouts. Only an explicit
// command on stdin can expose the rest of the torrent to a gated client.
constexpr lt::piece_index_t first_available{4};
constexpr lt::piece_index_t complementary{5};

} // namespace

int main(int argc, char* argv[])
try {
    if (argc < 3 || argc > 5) throw std::invalid_argument("expected directory and torrent format");
    auto const directory = std::filesystem::absolute(argv[1]);
    if (argc == 4 && std::string_view(argv[2]) == "v1" && std::string_view(argv[3]) == "burst")
        return probe::burst(directory);
    probe::make_fixture(directory, argv[2]);
    if (argc == 5)
        return probe::receive(directory, argv[3], std::stoi(argv[4]), first_available, complementary);

    std::string_view const mode = argc == 4 ? argv[3] : "magnet";
    bool const secure = mode == "secure-a" || mode == "secure-b" || mode == "secure-full";
    if (!secure && mode != "magnet" && mode != "gated")
        throw std::invalid_argument("unknown seed mode");
    std::vector<lt::piece_index_t> offered;
    if (mode == "secure-b") offered.push_back(complementary);
    if (mode == "gated" || mode == "secure-a") offered.push_back(first_available);
    lt::session session(secure ? probe::isolated(probe::Role::seed, true)
                               : probe::loopback(probe::Role::seed));
    auto const info = std::make_shared<lt::torrent_info>((directory / "seed.torrent").u8string());
    auto const handle = probe::load_seed(session, directory / "data", info, offered);
    auto const port = probe::ready_port(session, handle, offered);
    std::cout << port << std::endl;
    if (argc == 4) {
        // Only exchange exact topics. Metadata must cross the peer connection.
        lt::add_torrent_params identity;
        identity.info_hashes = handle.info_hashes();
        std::cout << lt::make_magnet_uri(identity) << std::endl;
    }
    std::string command;
    bool partial = !offered.empty();
    while (std::getline(std::cin, command)) {
        if (command == "complete" && partial) {
            handle.force_recheck();
            probe::ready_port(session, handle, {}, port);
            std::cout << "complete" << std::endl;
            partial = false;
        } else if (command == "uploaded" && secure) {
            std::cout << handle.status().total_payload_upload << std::endl;
        } else {
            throw std::invalid_argument("unknown seed command");
        }
    }
    return std::cin.eof() ? 0 : 1;
} catch (...) {
    std::cerr << "seed fixture failed\n";
    return 1;
}
