// A listener becomes visible only after its exact advertised set has been checked.
#pragma once

#include "network.hpp"

#include <libtorrent/add_torrent_params.hpp>
#include <libtorrent/alert_types.hpp>
#include <libtorrent/extensions/ut_metadata.hpp>
#include <libtorrent/session.hpp>
#include <libtorrent/torrent_info.hpp>
#include <libtorrent/torrent_status.hpp>
#include <chrono>
#include <filesystem>
#include <memory>
#include <stdexcept>
#include <vector>

namespace probe {
inline lt::torrent_handle load_seed(lt::session& session, std::filesystem::path const& directory,
                                    std::shared_ptr<lt::torrent_info> const& info,
                                    std::vector<lt::piece_index_t> const& offered)
{
    // Local peers normally bypass global rate limits. Charge this connection
    // to the global class so the supervisor can interrupt a partial transfer.
    lt::ip_filter classes;
    auto const local = lt::make_address("127.0.0.1");
    classes.add_rule(local, local, 1u << static_cast<unsigned>(lt::session::global_peer_class_id));
    session.set_peer_class_filter(classes);

    lt::add_torrent_params params;
    params.extensions.push_back(lt::create_ut_metadata_plugin);
    params.ti = info;
    if (!offered.empty()) {
        // Otherwise partial seeds could request each other's
        // pieces through the writer, invalidating source attribution.
        params.flags |= lt::torrent_flags::upload_mode;
        params.have_pieces.resize(params.ti->num_pieces(), false);
        for (auto piece : offered) params.have_pieces.set_bit(piece);
    }
    params.save_path = directory.u8string();
    params.flags &= ~(lt::torrent_flags::paused | lt::torrent_flags::auto_managed);
    params.flags |= lt::torrent_flags::disable_pex | lt::torrent_flags::disable_dht
        | lt::torrent_flags::disable_lsd;
    return session.add_torrent(params);
}

inline int ready_port(lt::session& session, lt::torrent_handle const& handle,
                      std::vector<lt::piece_index_t> const& offered, int port = 0)
{
    using namespace std::chrono_literals;
    auto const deadline = std::chrono::steady_clock::now() + 30s;
    bool checked = false;
    while (std::chrono::steady_clock::now() < deadline) {
        session.wait_for_alert(500ms);
        std::vector<lt::alert*> alerts;
        session.pop_alerts(&alerts);
        for (auto const* alert : alerts) {
#ifdef _WIN32
            check_listener(alert);
#endif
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
        if (!offered.empty()) {
            if (status.num_pieces != static_cast<int>(offered.size()))
                throw std::runtime_error("incorrect initial piece count");
            for (auto piece : offered)
                if (!handle.have_piece(piece)) throw std::runtime_error("incorrect initial piece");
            return port;
        }
        if (status.is_seeding) return port;
    }
    throw std::runtime_error("seed startup timed out");
}
}
