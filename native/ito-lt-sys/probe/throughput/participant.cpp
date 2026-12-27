// Setup and teardown are outside the measured interval. Reject protocol
// drift on both ends before announcing a runnable candidate.
#include "window.hpp"
#include "startup.hpp"
#include "../fixture/network.hpp"
#include <libtorrent/add_torrent_params.hpp>
#include <libtorrent/disabled_disk_io.hpp>
#include <libtorrent/extensions/ut_metadata.hpp>
#include <libtorrent/magnet_uri.hpp>
#include <algorithm>
#include <filesystem>
#include <iostream>

namespace throughput::window {
namespace {
using sp = lt::settings_pack;

lt::session_params settings(Trial const& trial, std::shared_ptr<lt::torrent_info> const& source)
{
    auto params = probe::loopback(trial.source() ? probe::Role::seed : probe::Role::client);
    auto& cfg = params.settings;
    cfg.set_bool(sp::enable_incoming_tcp, trial.candidate() || trial.source());
    cfg.set_bool(sp::enable_ip_notifier, false);
    cfg.set_int(sp::upload_rate_limit, 0);
    cfg.set_int(sp::in_enc_policy, sp::pe_disabled);
    cfg.set_int(sp::out_enc_policy, sp::pe_disabled);
    cfg.set_int(sp::allowed_fast_set_size, 0);
    cfg.set_int(sp::connections_limit, connections);
    cfg.set_int(sp::connections_slack, 0);
    cfg.set_bool(sp::allow_multiple_connections_per_ip, true);
    cfg.set_int(sp::max_peer_recv_buffer_size, receive_buffer);
    cfg.set_int(sp::max_allowed_in_request_queue, 32);
    cfg.set_int(sp::send_buffer_watermark, 32768);
    cfg.set_int(sp::send_buffer_low_watermark, initial_window(trial.candidate()));
    cfg.set_int(sp::max_metadata_size, 4 * mib);
    cfg.set_int(sp::max_piece_count, 1 << 20);
    cfg.set_int(sp::alert_mask, lt::alert_category::error | lt::alert_category::status
                                | lt::alert_category::storage);
    if (trial.source()) params.disk_io_constructor = synthetic(source);
    if (trial.meter()) {
        params.disk_io_constructor = lt::disabled_disk_io_constructor;
        cfg.set_bool(sp::disable_hash_checks, true);
    }
    return params;
}

void setup(Trial const& trial)
{
    auto const local = lt::make_address("127.0.0.1");
    lt::add_torrent_params params;
    params.save_path = std::filesystem::current_path().u8string();
    params.extensions.push_back(lt::create_ut_metadata_plugin);
    params.flags = lt::torrent_flags::duplicate_is_error | lt::torrent_flags::apply_ip_filter
        | lt::torrent_flags::disable_pex | lt::torrent_flags::disable_dht
        | lt::torrent_flags::disable_lsd | lt::torrent_flags::override_trackers
        | lt::torrent_flags::override_web_seeds;
    params.upload_limit = trial.caps().upload;
    params.download_limit = trial.caps().download;
    if (trial.source()) {
        params.ti = load(trial.fixture);
        params.flags |= lt::torrent_flags::seed_mode;
    } else {
        auto const& magnet = trial.fixture.file;
        ensure(magnet.size() == 60 && magnet.substr(0, 20) == "magnet:?xt=urn:btih:"
               && magnet.find_first_not_of("0123456789abcdefABCDEF", 20) == magnet.npos);
        params.info_hashes = lt::parse_magnet_uri(magnet).info_hashes;
        params.flags |= lt::torrent_flags::upload_mode;
    }
    lt::session session(settings(trial, params.ti));
    lt::ip_filter classes;
    classes.add_rule(local, local, 1u << static_cast<unsigned>(lt::session::global_peer_class_id));
    session.set_peer_class_filter(classes);
    auto const handle = session.add_torrent(params);
    verify(session, handle, trial.caps(), trial.candidate());
    offer_start(session, handle, trial.caps());
    auto const actual = session.get_settings();
    ensure(actual.get_int(sp::in_enc_policy) == sp::pe_disabled
           && actual.get_int(sp::out_enc_policy) == sp::pe_disabled
           && actual.get_bool(sp::disable_hash_checks) == trial.meter());
    for (auto port : trial.ports) handle.connect_peer({local, port}, {}, {});
    drive(session, handle, trial);
}

Role role(std::string_view input)
{
    if (input == "source") return Role::source;
    if (input == "bare") return Role::bare;
    if (input == "seed-candidate") return Role::seed_candidate;
    if (input == "ceiling") return Role::ceiling;
    if (input == "meter") return Role::meter;
    if (input == "verify") return Role::verify;
    throw std::invalid_argument("unknown role");
}
}

int run(int argc, char* argv[])
{
    ensure(argc >= 6);
    Fixture fixture{std::stoi(argv[3]), std::stoll(argv[4]), argv[5]};
    ensure((fixture.width == mib || fixture.width == 4 * mib) && fixture.bytes > 0
           && fixture.bytes <= (INT64_C(384) << 30)
           && 1 + (fixture.bytes - 1) / fixture.width <= 200000);
    // Only the checkpoint seed takes a file count. Receiver arguments
    // remain ports, and no piece may straddle two checkpoint payloads.
    std::string_view const route{argv[2]};
    if ((route == "fixture" && argc == 7) || (route == "source" && argc == 8)) {
        char const* count = argv[--argc];
        fixture.files = std::stoi(count);
        ensure(fixture.files >= 2 && fixture.files <= 256 && count == std::to_string(fixture.files)
               && fixture.width == mib && argv[3] == std::to_string(fixture.width)
               && (fixture.bytes == (INT64_C(4) << 30) || fixture.bytes == 1792 * mib)
               && argv[4] == std::to_string(fixture.bytes) && fixture.bytes % (fixture.files * mib) == 0);
    }
    if (route == "fixture") {
        ensure(argc == 6 && !std::filesystem::exists(fixture.file));
        create(fixture);
        return 0;
    }
    ensure(argc >= 7 && std::filesystem::is_empty("."));
    int const seconds = std::stoi(argv[6]);
    ensure(seconds > 0 && seconds <= 660);
    Trial trial{fixture, role(route), {}, std::chrono::seconds(seconds + 60)};
    ensure(trial.source() ? argc == 7 : (argc == 8 || argc == 11));
    for (int index = 7; index < argc; ++index) {
        int const port = std::stoi(argv[index]);
        ensure(port > 0 && port <= UINT16_MAX
               && std::find(trial.ports.begin(), trial.ports.end(), port) == trial.ports.end());
        trial.ports.push_back(static_cast<std::uint16_t>(port));
    }
    setup(trial);
    std::cout << "retired" << std::endl;
    std::string command;
    ensure(std::getline(std::cin, command) && command == "exit");
    return 0;
}
}
