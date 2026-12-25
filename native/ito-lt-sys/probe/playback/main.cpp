// The reference receives the same hash-only topic and payload grant as
// Ito. Neither role can discover peers or exchange payload off loopback.
#include "stream.hpp"
#include "../fixture/receiver.hpp"
#include "../fixture/source.hpp"
#include <libtorrent/magnet_uri.hpp>
#include <filesystem>
#include <iostream>
#include <string>

namespace playback {
using namespace std::chrono_literals;

void signal(std::string_view stage)
{
    std::cout << stage << std::endl;
    std::string command;
    require(std::getline(std::cin, command) && command == "go");
}

void inspect(lt::alert const* event)
{
    require(!lt::alert_cast<lt::alerts_dropped_alert>(event)
            && !lt::alert_cast<lt::hash_failed_alert>(event)
            && !lt::alert_cast<lt::file_error_alert>(event)
            && !lt::alert_cast<lt::torrent_error_alert>(event)
            && !lt::alert_cast<lt::session_error_alert>(event));
}

namespace {
lt::session_params session_settings(bool seed)
{
    using sp = lt::settings_pack;
    auto config = probe::isolated(seed ? probe::Role::seed : probe::Role::client, true);
    auto& settings = config.settings;
    settings.set_int(sp::upload_rate_limit, 0);
    settings.set_int(sp::allowed_fast_set_size, 0);
    settings.set_int(sp::connections_limit, 16);
    settings.set_int(sp::connections_slack, 0);
    settings.set_int(sp::max_peer_recv_buffer_size, 512 * 1024);
    settings.set_int(sp::alert_mask,
        lt::alert_category::error | lt::alert_category::status | lt::alert_category::storage);
    settings.set_bool(sp::enable_ip_notifier, false);
    return config;
}

void source(lt::session& session, int width, std::string_view protocol, bool stream, int bytes)
{
    auto const info = fixture(width, protocol, bytes);
    auto const handle = probe::load_seed(session, std::filesystem::current_path(), info, {});
    int const port = probe::ready_port(session, handle, {});
    lt::add_torrent_params identity;
    identity.info_hashes = info->info_hashes();
    std::cout << "source " << port << " " << lt::make_magnet_uri(identity) << std::endl;
    std::string command;
    require(std::getline(std::cin, command) && command == "finish");
    auto const status = handle.status();
    require(!status.errc && !status.total_payload_download);
    require(stream ? (status.total_payload_upload >= 4 * width && status.total_payload_upload <= bytes)
                   : status.total_payload_upload == bytes);
    std::cout << "sent " << status.total_payload_upload << std::endl;
}

void receive(lt::session& session, int width, int port, std::string const& topic, int rounds,
             bool stream, int bytes)
{
    require(port > 0 && port <= UINT16_MAX && rounds > 0 && rounds <= 1000);
    auto const local = lt::make_address("127.0.0.1");
    lt::ip_filter classes;
    classes.add_rule(local, local, 1u << static_cast<unsigned>(lt::session::global_peer_class_id));
    session.set_peer_class_filter(classes);

    lt::add_torrent_params params;
    params.info_hashes = lt::parse_magnet_uri(topic).info_hashes;
    require(lt::make_magnet_uri(params) == topic);
    params.save_path = std::filesystem::current_path().u8string();
    params.extensions.push_back(lt::create_ut_metadata_plugin);
    params.flags = lt::torrent_flags::duplicate_is_error | lt::torrent_flags::apply_ip_filter
        | lt::torrent_flags::disable_pex | lt::torrent_flags::disable_dht
        | lt::torrent_flags::disable_lsd | lt::torrent_flags::override_trackers
        | lt::torrent_flags::override_web_seeds | lt::torrent_flags::upload_mode;
    params.download_limit = 16 * mib;
    params.upload_limit = 4 * mib;
    auto const handle = session.add_torrent(params);
    auto const flags = params.info_hashes.has_v2()
        ? lt::pex_encryption | lt::pex_lt_v2 : lt::pex_encryption;
    handle.connect_peer({local, static_cast<unsigned short>(port)}, {}, flags);
    bool granted = false;
    auto const deadline = Clock::now() + 60s;
    for (;;) {
        require(Clock::now() < deadline);
        std::vector<lt::alert*> alerts;
        session.pop_alerts(&alerts);
        for (auto const* event : alerts) inspect(event);
        auto const status = handle.status();
        require(!status.errc && !status.total_payload_upload);
        if (!granted && status.has_metadata && status.state == lt::torrent_status::downloading) {
            std::vector<lt::peer_info> peers;
            handle.get_peer_info(peers);
            auto const info = handle.torrent_file();
            require(peers.size() == 1 && peers[0].ip.address() == local && peers[0].ip.port() == port
                && (peers[0].flags & lt::peer_info::rc4_encrypted) && !status.total_payload_download
                && info && info->total_size() == bytes && info->piece_length() == width
                && handle.download_limit() == 16 * mib && handle.upload_limit() == 4 * mib);
            if (stream) signal("selected");
            handle.unset_flags(lt::torrent_flags::upload_mode);
            if (stream) {
                Stream pending;
                measure(session, handle, width, 1, bytes, &pending);
                return;
            }
            granted = true;
        }
        if (status.is_seeding) {
            require(granted && status.total_payload_download == bytes
                && status.num_pieces == bytes / width);
            break;
        }
        session.wait_for_alert(1ms);
    }
    handle.flush_cache();
    for (;;) {
        require(Clock::now() < deadline);
        std::vector<lt::alert*> alerts;
        session.pop_alerts(&alerts);
        for (auto const* event : alerts) {
            inspect(event);
            if (lt::alert_cast<lt::cache_flushed_alert>(event)) {
                signal("verified");
                measure(session, handle, width, rounds, bytes);
                return;
            }
        }
        session.wait_for_alert(1ms);
    }
}
}
}

int main(int argc, char* argv[])
try {
    using namespace playback;
    require((argc == 4 || argc == 6) && std::filesystem::is_empty("."));
    std::string_view const role{argv[1]};
    int const width = std::stoi(argv[2]);
    require(width == 16384 || width == mib || width == 4 * mib);
    if (role == "fixture" && argc == 4) {
        fixture(width, argv[3]);
        return 0;
    }
    bool const seed = role == "source" || role == "stream-source" || role == "hot-source";
    require(seed ? argc == 4 : (role == "bare" || role == "stream" || role == "hot-bare") && argc == 6);
    bool const hot = role == "hot-source" || role == "hot-bare";
    if (hot) require(seed ? std::string_view{argv[3]} == "v1" : std::string_view{argv[5]} == "100");
    int const bytes = hot ? 8 * width : length;
    if (role == "stream") require(std::string_view{argv[5]} == "1");
    {
        lt::session session(session_settings(seed));
        if (seed) source(session, width, argv[3], role == "stream-source", bytes);
        else receive(session, width, std::stoi(argv[3]), argv[4], std::stoi(argv[5]), role == "stream", bytes);
    }
    if (!seed || hot) playback::signal("closed");
    return 0;
} catch (...) {
    std::cerr << "playback peer failed\n";
    return 1;
}
