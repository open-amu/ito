// Advertise a port only after the loopback listener and promised pieces are ready.
// The supervisor owns stdin and closes it to release the session and its handles.
#include "layout.hpp"
#include "network.hpp"

#include <libtorrent/add_torrent_params.hpp>
#include <libtorrent/alert_types.hpp>
#include <libtorrent/extensions/ut_metadata.hpp>
#include <libtorrent/magnet_uri.hpp>
#include <libtorrent/session.hpp>
#include <libtorrent/torrent_info.hpp>
#include <libtorrent/torrent_status.hpp>

#include <chrono>
#include <iostream>
#include <limits>
#include <memory>
#include <stdexcept>
#include <string>
#include <string_view>

namespace {

// This piece lies entirely inside b.bin in all three layouts. Only an explicit
// command on stdin can expose the rest of the torrent to a gated client.
constexpr lt::piece_index_t first_available{4};

lt::torrent_handle load_seed(lt::session& session, std::filesystem::path const& directory,
                             bool gated)
{
    // Local peers normally bypass global rate limits. Charge this connection
    // to the global class so the supervisor can interrupt a partial transfer.
    lt::ip_filter classes;
    auto const local = lt::make_address("127.0.0.1");
    classes.add_rule(local, local, 1u << static_cast<unsigned>(lt::session::global_peer_class_id));
    session.set_peer_class_filter(classes);

    lt::add_torrent_params params;
    params.extensions.push_back(lt::create_ut_metadata_plugin);
    params.ti = std::make_shared<lt::torrent_info>((directory / "seed.torrent").string());
    if (gated) {
        params.have_pieces.resize(params.ti->num_pieces(), false);
        params.have_pieces.set_bit(first_available);
    }
    params.save_path = (directory / "data").string();
    params.flags &= ~(lt::torrent_flags::paused | lt::torrent_flags::auto_managed);
    params.flags |= lt::torrent_flags::disable_pex | lt::torrent_flags::disable_dht
        | lt::torrent_flags::disable_lsd;
    return session.add_torrent(params);
}

int ready_port(lt::session& session, lt::torrent_handle const& handle, bool gated, int port = 0)
{
    using namespace std::chrono_literals;
    auto const deadline = std::chrono::steady_clock::now() + 30s;
    bool checked = false;
    while (std::chrono::steady_clock::now() < deadline) {
        session.wait_for_alert(500ms);
        std::vector<lt::alert*> alerts;
        session.pop_alerts(&alerts);
        for (auto const* alert : alerts) {
            if (auto const* listener = lt::alert_cast<lt::listen_succeeded_alert>(alert)) {
                if (listener->address != lt::make_address("127.0.0.1"))
                    throw std::runtime_error("unexpected listen address");
                if (listener->socket_type == lt::socket_type_t::tcp) port = listener->port;
            }
            if (auto const* ready = lt::alert_cast<lt::torrent_checked_alert>(alert))
                checked = ready->handle == handle;
            if (lt::alert_cast<lt::listen_failed_alert>(alert)
                || lt::alert_cast<lt::alerts_dropped_alert>(alert)
                || lt::alert_cast<lt::hash_failed_alert>(alert)
                || lt::alert_cast<lt::file_error_alert>(alert)
                || lt::alert_cast<lt::session_error_alert>(alert))
                throw std::runtime_error("seed initialization failed");
        }
        auto const status = handle.status();
        if (status.errc) throw std::runtime_error("seed unavailable");
        if (port == 0 || !checked) continue;
        if (gated && (status.num_pieces != 1 || !handle.have_piece(first_available)))
            throw std::runtime_error("incorrect initial piece set");
        if (gated || status.is_seeding) return port;
    }
    throw std::runtime_error("seed startup timed out");
}

} // namespace

int main(int argc, char* argv[])
try {
    if (argc != 3 && argc != 4) throw std::invalid_argument("expected directory and torrent format");
    bool const gated = argc == 4 && std::string_view(argv[3]) == "gated";
    if (argc == 4 && !gated && std::string_view(argv[3]) != "magnet")
        throw std::invalid_argument("unknown seed mode");
    auto const directory = std::filesystem::absolute(argv[1]);
    probe::make_fixture(directory, argv[2]);
    lt::session session(probe::loopback(probe::Role::seed));
    auto const handle = load_seed(session, directory, gated);
    auto const port = ready_port(session, handle, gated);
    std::cout << port << std::endl;
    if (argc == 4) {
        // Only exchange exact topics. Metadata must cross the peer connection.
        lt::add_torrent_params identity;
        identity.info_hashes = handle.info_hashes();
        std::cout << lt::make_magnet_uri(identity) << std::endl;
    }
    if (gated) {
        std::string command;
        if (!std::getline(std::cin, command)) return std::cin.eof() ? 0 : 1;
        if (command != "complete") throw std::invalid_argument("unknown seed command");
        handle.force_recheck();
        ready_port(session, handle, false, port);
        std::cout << "complete" << std::endl;
    }
    std::cin.ignore(std::numeric_limits<std::streamsize>::max());
    return std::cin.eof() ? 0 : 1;
} catch (...) {
    std::cerr << "seed fixture failed\n";
    return 1;
}
