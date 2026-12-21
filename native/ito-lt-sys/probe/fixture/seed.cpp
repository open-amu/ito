// Advertise a TCP port only after the loopback listener and all pieces are ready.
// The supervisor owns stdin and closes it to release the session and its handles.
#include "layout.hpp"
#include "network.hpp"

#include <libtorrent/add_torrent_params.hpp>
#include <libtorrent/alert_types.hpp>
#include <libtorrent/extensions/ut_metadata.hpp>
#include <libtorrent/session.hpp>
#include <libtorrent/torrent_info.hpp>
#include <libtorrent/torrent_status.hpp>

#include <chrono>
#include <iostream>
#include <limits>
#include <memory>
#include <stdexcept>

namespace {

lt::torrent_handle load_seed(lt::session& session, std::filesystem::path const& directory)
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
    params.save_path = (directory / "data").string();
    params.flags &= ~(lt::torrent_flags::paused | lt::torrent_flags::auto_managed);
    params.flags |= lt::torrent_flags::disable_pex | lt::torrent_flags::disable_dht
        | lt::torrent_flags::disable_lsd;
    return session.add_torrent(params);
}

int ready_port(lt::session& session, lt::torrent_handle const& handle)
{
    using namespace std::chrono_literals;
    auto const deadline = std::chrono::steady_clock::now() + 30s;
    int port = 0;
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
        if (port > 0 && checked && status.is_seeding) return port;
    }
    throw std::runtime_error("seed startup timed out");
}

} // namespace

int main(int argc, char* argv[])
try {
    if (argc != 3) throw std::invalid_argument("expected directory and torrent format");
    auto const directory = std::filesystem::absolute(argv[1]);
    probe::make_fixture(directory, argv[2]);
    lt::session session(probe::loopback(probe::Role::seed));
    auto const handle = load_seed(session, directory);
    std::cout << ready_port(session, handle) << std::endl;
    std::cin.ignore(std::numeric_limits<std::streamsize>::max());
    return std::cin.eof() ? 0 : 1;
} catch (...) {
    std::cerr << "seed fixture failed\n";
    return 1;
}
