// A single encrypted connection delivers metadata first. Both receiver
// clocks start on the payload grant. The memory receiver verifies after timing.
#include "../fixture/network.hpp"
#include "limits.hpp"
#include "receiver.hpp"
#include "startup.hpp"
#include <libtorrent/disabled_disk_io.hpp>
#include "window.hpp"
#include "sample.hpp"
#include <libtorrent/add_torrent_params.hpp>
#include <libtorrent/alert_types.hpp>
#include <libtorrent/extensions/ut_metadata.hpp>
#include <libtorrent/magnet_uri.hpp>
#include <libtorrent/session.hpp>
#include <libtorrent/torrent_status.hpp>
#include <chrono>
#include <filesystem>
#include <iostream>
#include <stdexcept>
#include <string_view>

namespace {
using namespace std::chrono_literals;
using Clock = std::chrono::steady_clock;
using namespace throughput;

void require(bool test)
{
    if (!test) throw std::runtime_error("throughput peer contract failed");
}

lt::session_params settings(bool seed, bool candidate)
{
    using sp = lt::settings_pack;
    auto params = probe::loopback(seed ? probe::Role::seed : probe::Role::client);
    auto& cfg = params.settings;
    cfg.set_bool(sp::enable_incoming_tcp, true);
    cfg.set_bool(sp::enable_ip_notifier, false);
    cfg.set_int(sp::upload_rate_limit, 0);
    cfg.set_int(sp::in_enc_policy, sp::pe_forced);
    cfg.set_int(sp::out_enc_policy, sp::pe_forced);
    cfg.set_int(sp::allowed_enc_level, sp::pe_rc4);
    cfg.set_int(sp::allowed_fast_set_size, 0);
    cfg.set_int(sp::connections_limit, connections);
    cfg.set_int(sp::connections_slack, 0);
    cfg.set_int(sp::max_peer_recv_buffer_size, receive_buffer);
    cfg.set_int(sp::max_allowed_in_request_queue, 32);
    cfg.set_int(sp::send_buffer_watermark, 32768);
    cfg.set_int(sp::send_buffer_low_watermark, initial_window(candidate));
    cfg.set_int(sp::alert_mask, lt::alert_category::error
        | lt::alert_category::status | lt::alert_category::storage);
    return params;
}

template <typename Predicate>
void until(lt::session& session, lt::torrent_handle const& handle, Predicate predicate)
{
    auto deadline = Clock::now() + 60s;
    do {
        std::vector<lt::alert*> alerts;
        session.pop_alerts(&alerts);
        for (auto const* event : alerts) {
            if (lt::alert_cast<lt::alerts_dropped_alert>(event)
                || lt::alert_cast<lt::hash_failed_alert>(event)
                || lt::alert_cast<lt::file_error_alert>(event)
                || lt::alert_cast<lt::session_error_alert>(event))
                throw std::runtime_error("unexpected peer failure");
        }
        auto status = handle.status();
        require(!status.errc);
        if (predicate(status)) return;
        session.wait_for_alert(1ms);
    } while (Clock::now() < deadline);
    throw std::runtime_error("throughput peer timed out");
}

void report(lt::session& session, lt::torrent_handle const& handle, bool source, Limits expected)
{
    std::string command;
    while (std::getline(std::cin, command)) {
        require(command == "sent" || command == "finish");
        int const minimum = command == "sent" ? 16384 : length;
        until(session, handle, [&](auto const& s) { return s.total_payload_upload >= minimum; });
        auto const status = handle.status();
        std::cout << "sent " << status.total_payload_upload;
        if (source && command == "finish") {
            auto const actual = verify(session, handle, expected);
            require(status.total_payload_download == 0);
            std::cout << " " << status.total_payload_download
                      << " " << actual.upload << " " << actual.download;
        }
        std::cout << std::endl;
        if (command == "finish") return;
    }
    throw std::runtime_error("missing final counter");
}

void receive(lt::session& session, lt::torrent_handle const& handle, int width, int port)
{
    auto const local = lt::make_address("127.0.0.1");
    require(port > 0 && port <= 65535);
    handle.connect_peer({local, static_cast<unsigned short>(port)}, {}, lt::pex_encryption);
    until(session, handle, [&](auto const& s) {
        if (!s.has_metadata || s.state != lt::torrent_status::downloading) return false;
        std::vector<lt::peer_info> peers;
        handle.get_peer_info(peers);
        if (peers.size() != 1 || !session.listen_port()) return false;
        require(peers[0].ip.address() == local && peers[0].ip.port() == port
                && (peers[0].flags & lt::peer_info::rc4_encrypted));
        return true;
    });
    auto const info = handle.torrent_file();
    require(info && info->total_size() == length && info->piece_length() == width
            && handle.status().total_payload_download == 0);
    std::cout << "ready " << session.listen_port() << std::endl;
    std::string command;
    require(std::getline(std::cin, command) && command == "go");
    auto const start = Clock::now();
    auto first = start;
    auto four = start;
    handle.unset_flags(lt::torrent_flags::upload_mode);
    until(session, handle, [&](auto const& s) {
        auto const observed = Clock::now();
        if (s.total_payload_download && first == start) first = observed;
        if (s.total_payload_download >= 4 * mib && four == start) four = observed;
        return s.is_seeding;
    });
    auto const us = std::chrono::duration_cast<std::chrono::microseconds>(Clock::now() - start);
    auto const done = handle.status();
    require(done.total_payload_download == length && done.num_pieces == length / width);
    auto const initial = std::chrono::duration_cast<std::chrono::microseconds>(first - start);
    auto const prefix = std::chrono::duration_cast<std::chrono::microseconds>(four - start);
    std::cout << "received " << done.total_payload_download << " " << us.count()
              << " " << initial.count() << " " << prefix.count() << std::endl;
}
}

int main(int argc, char* argv[])
try {
    if (argc == 2 && std::string_view(argv[1]) == "receiver-check") return receiver_check();
    if (argc == 2 && std::string_view(argv[1]) == "startup-check") return startup_check();
    if (argc >= 2 && std::string_view(argv[1]) == "window") return window::run(argc, argv);
    require((argc == 4 || argc == 5) && std::filesystem::is_empty("."));
    std::string_view role{argv[1]};
    bool const seed = role == "source";
    bool const bare = role == "bare" || role == "group";
    require(seed ? argc == 4 : (bare || role == "sink" || role == "memory") && argc == 5);
    auto const limits = seed ? source_limits(argv[3]) : Limits{rate, rate};
    int const width = std::stoi(argv[2]);
    require(width == 16384 || width == mib || width == 4 * mib);
    auto options = settings(seed, bare);
    if (role == "group") options.settings.set_bool(lt::settings_pack::allow_multiple_connections_per_ip, true);
    std::shared_ptr<Receiver> capture;
    if (role == "memory") {
        require(width == mib);
        capture = std::make_shared<Receiver>();
        options.disk_io_constructor = lt::disabled_disk_io_constructor;
        options.settings.set_bool(lt::settings_pack::disable_hash_checks, true);
    }
    lt::session session(std::move(options));
    lt::ip_filter classes;
    auto const local = lt::make_address("127.0.0.1");
    classes.add_rule(local, local, 1u << static_cast<unsigned>(lt::session::global_peer_class_id));
    session.set_peer_class_filter(classes);
    lt::add_torrent_params params;
    params.save_path = std::filesystem::current_path().u8string();
    params.extensions.push_back(lt::create_ut_metadata_plugin);
    if (capture) params.extensions.push_back([capture](auto const&, auto) { return capture; });
    params.flags = lt::torrent_flags::duplicate_is_error | lt::torrent_flags::apply_ip_filter
        | lt::torrent_flags::disable_pex | lt::torrent_flags::disable_dht
        | lt::torrent_flags::disable_lsd | lt::torrent_flags::override_trackers
        | lt::torrent_flags::override_web_seeds;
    params.upload_limit = limits.upload;
    params.download_limit = limits.download;
    if (seed) params.ti = generate(width);
    else {
        std::string_view const magnet{argv[4]};
        require(magnet.size() == 60 && magnet.substr(0, 20) == "magnet:?xt=urn:btih:"
                && magnet.find_first_not_of("0123456789abcdefABCDEF", 20) == magnet.npos);
        params.info_hashes = lt::parse_magnet_uri(argv[4]).info_hashes;
        params.flags |= lt::torrent_flags::upload_mode;
    }
    auto const handle = session.add_torrent(params);
    verify(session, handle, limits, bare);
    // The source keeps its own quota under test.
    if (!seed) offer_start(session, handle, limits);
    if (seed) {
        until(session, handle, [&](auto const& s) { return s.is_seeding && session.listen_port(); });
        lt::add_torrent_params identity;
        identity.info_hashes = handle.info_hashes();
        std::cout << "source " << session.listen_port() << " " << lt::make_magnet_uri(identity)
                  << std::endl;
    } else receive(session, handle, width, std::stoi(argv[3]));
    if (capture) {
        std::string command;
        require(std::getline(std::cin, command) && command == "verify");
        capture->report(*handle.torrent_file());
    } else if (role != "sink") report(session, handle, seed, limits);
    return 0;
} catch (std::exception const&) {
    std::cerr << "throughput peer failed\n";
    return 1;
}
