// Three independent TCP seeds share one read-only payload. The client gets
// metainfo in advance so the session counters describe only this transfer.
#include "cancels/requests.hpp"
#include "cancels/sequential.hpp"
#include "../fixture/receiver.hpp"
#include "../fixture/source.hpp"
#include <array>
#include <numeric>

namespace playback::cancels {
using namespace std::chrono_literals;
using Ports = std::array<unsigned short, 3>;
using Suppliers = std::array<int64_t, 3>;
namespace fs = std::filesystem;

lt::session_params settings(bool seed)
{
    using sp = lt::settings_pack;
    auto params = probe::isolated(seed ? probe::Role::seed : probe::Role::client, true);
    auto& cfg = params.settings;
    cfg.set_bool(sp::enable_ip_notifier, false);
    cfg.set_bool(sp::allow_multiple_connections_per_ip, true);
    cfg.set_int(sp::upload_rate_limit, seed ? 4 * mib : 0);
    cfg.set_int(sp::allowed_fast_set_size, 0);
    cfg.set_int(sp::connections_limit, 16);
    cfg.set_int(sp::connections_slack, 0);
    cfg.set_int(sp::max_peer_recv_buffer_size, 512 * 1024);
    cfg.set_int(sp::alert_mask, lt::alert_category::error | lt::alert_category::status
                | lt::alert_category::storage | lt::alert_category::piece_progress);
    return params;
}

std::vector<lt::alert*> collect(lt::session& session)
{
    std::vector<lt::alert*> batch;
    session.pop_alerts(&batch);
    for (auto const* event : batch) {
        require(!lt::alert_cast<lt::alerts_dropped_alert>(event)
                && !lt::alert_cast<lt::hash_failed_alert>(event)
                && !lt::alert_cast<lt::file_error_alert>(event)
                && !lt::alert_cast<lt::torrent_error_alert>(event)
                && !lt::alert_cast<lt::session_error_alert>(event)
                && !lt::alert_cast<lt::listen_failed_alert>(event));
    }
    return batch;
}

void seed(int width)
{
    auto const info = fixture(width, "v1");
    std::array<lt::session, 3> sessions{
        lt::session(settings(true)), lt::session(settings(true)), lt::session(settings(true))};
    std::array<lt::torrent_handle, 3> handles;
    Ports ports;
    for (std::size_t i = 0; i < ports.size(); ++i) {
        auto copy = std::make_shared<lt::torrent_info>(*info);
        handles[i] = probe::load_seed(sessions[i], fs::current_path(), copy, {});
        ports[i] = static_cast<unsigned short>(probe::ready_port(sessions[i], handles[i], {}));
    }
    std::cout << "ready";
    for (auto port : ports) std::cout << " " << port;
    std::cout << std::endl;
    std::string command;
    require(std::getline(std::cin, command) && command == "finish");
    Suppliers sent{};
    for (std::size_t i = 0; i < handles.size(); ++i) {
        auto const status = handles[i].status();
        collect(sessions[i]);
        require(!status.errc && status.is_seeding && !status.total_payload_download
                && status.total_payload_upload > 0 && status.total_payload_upload % unit == 0);
        sent[i] = status.total_payload_upload;
    }
    require(std::accumulate(sent.begin(), sent.end(), int64_t{}) >= length);
    std::cout << "sent";
    for (auto bytes : sent) std::cout << " " << bytes;
    std::cout << std::endl;
}

bool connected(lt::torrent_handle const& handle, Ports const& ports, Suppliers& bytes)
{
    std::vector<lt::peer_info> peers;
    handle.get_peer_info(peers);
    if (peers.size() != ports.size()) return false;
    for (std::size_t i = 0; i < ports.size(); ++i) {
        auto const peer = std::find_if(peers.begin(), peers.end(), [&](auto const& p) {
            return p.ip.address() == lt::make_address("127.0.0.1") && p.ip.port() == ports[i];
        });
        if (peer == peers.end() || !(peer->flags & lt::peer_info::seed)
            || !(peer->flags & lt::peer_info::rc4_encrypted)) return false;
        bytes[i] = peer->total_download;
    }
    return true;
}

lt::torrent_handle prepare(lt::session& session, int width, Ports const& ports,
                           std::shared_ptr<Requests> const& trace)
{
    auto const local = lt::make_address("127.0.0.1");
    lt::ip_filter classes;
    classes.add_rule(local, local, 1u << static_cast<unsigned>(lt::session::global_peer_class_id));
    session.set_peer_class_filter(classes);
    require(fs::is_directory(fs::symlink_status("../seed"))
            && fs::is_regular_file(fs::symlink_status("../seed/sample.torrent"))
            && fs::file_size("../seed/sample.torrent") < mib);
    lt::add_torrent_params params;
    params.ti = std::make_shared<lt::torrent_info>("../seed/sample.torrent");
    auto const& info = *params.ti;
    require(info.info_hashes().has_v1() && !info.info_hashes().has_v2() && info.num_files() == 1
            && info.files().file_path(lt::file_index_t{0}) == "sample.bin"
            && info.total_size() == length && info.piece_length() == width
            && info.trackers().empty() && info.web_seeds().empty());
    params.save_path = fs::current_path().u8string();
    params.extensions.push_back([trace](auto const&, auto) { return trace; });
    params.flags = lt::torrent_flags::duplicate_is_error | lt::torrent_flags::apply_ip_filter
        | lt::torrent_flags::disable_pex | lt::torrent_flags::disable_dht
        | lt::torrent_flags::disable_lsd | lt::torrent_flags::override_trackers
        | lt::torrent_flags::override_web_seeds | lt::torrent_flags::upload_mode;
    params.download_limit = 16 * mib;
    params.upload_limit = 4 * mib;
    auto const handle = session.add_torrent(params);
    for (auto port : ports) handle.connect_peer({local, port}, {}, lt::pex_encryption);
    auto const end = Clock::now() + 15s;
    Suppliers bytes{};
    while (!connected(handle, ports, bytes)) {
        require(Clock::now() < end);
        session.wait_for_alert(5ms);
        collect(session);
    }
    auto const status = handle.status();
    require(!status.errc && status.state == lt::torrent_status::downloading && !status.num_pieces
            && !status.total_payload_download && !trace->snapshot().requests);
    return handle;
}

void receive(int width, Ports const& ports, std::string_view role)
{
    auto trace = std::make_shared<Requests>(width);
    lt::session session(settings(false));
    auto const handle = prepare(session, width, ports, trace);
    Sequential reads(handle, width, role);
    int64_t download = 0;
    auto const end = Clock::now() + 75s;
    auto const start = lt::clock_type::now();
    handle.unset_flags(lt::torrent_flags::upload_mode);
    while (!download || !reads.done() || !trace->snapshot().drained()) {
        require(Clock::now() < end);
        reads.advance();
        session.wait_for_alert(1ms);
        for (auto const* event : collect(session)) {
            if (auto const* reply = lt::alert_cast<lt::read_piece_alert>(event)) reads.accept(*reply);
            if (auto const* done = lt::alert_cast<lt::torrent_finished_alert>(event)) {
                // Stamp the actual completion before any remaining player
                // reads, late PIECE or FAST reject messages have drained.
                download = std::chrono::duration_cast<std::chrono::microseconds>(
                    done->timestamp() - start).count();
                require(done->handle == handle && download > 0);
            }
        }
    }
    auto const status = handle.status();
    Suppliers bytes{};
    require(!status.errc && status.is_seeding && status.num_pieces == length / width
            && !status.total_failed_bytes && !status.total_payload_upload
            && connected(handle, ports, bytes) && *std::min_element(bytes.begin(), bytes.end()) > 0
            && std::accumulate(bytes.begin(), bytes.end(), int64_t{}) == status.total_payload_download);
    session.post_session_stats();
    for (;;) {
        require(Clock::now() < end);
        session.wait_for_alert(10ms);
        for (auto const* event : collect(session)) {
            auto const* stats = lt::alert_cast<lt::session_stats_alert>(event);
            if (!stats) continue;
            trace->snapshot().report(*stats, status.total_payload_download);
            reads.report();
            std::cout << ",\"download_us\":" << download << ",\"peers\":" << bytes.size()
                      << ",\"supplier_bytes\":[" << bytes[0] << "," << bytes[1] << "," << bytes[2]
                      << "]}" << std::endl;
            return;
        }
    }
}
}

int main(int argc, char* argv[])
try {
    using namespace playback;
    require((argc == 3 || argc == 6) && std::filesystem::is_empty("."));
    std::string_view const role{argv[1]};
    int const width = std::stoi(argv[2]);
    require(std::to_string(width) == argv[2] && (width == mib / 4 || width == mib || width == 4 * mib));
    if (role == "seed" && argc == 3) {
        cancels::seed(width);
        return 0;
    }
    require((role == "download" || role == "playback" || role == "window") && argc == 6);
    cancels::Ports ports{};
    for (std::size_t i = 0; i < ports.size(); ++i) {
        int const port = std::stoi(argv[3 + i]);
        require(port > 0 && port <= UINT16_MAX && std::to_string(port) == argv[3 + i]
                && std::find(ports.begin(), ports.end(), port) == ports.end());
        ports[i] = static_cast<unsigned short>(port);
    }
    cancels::receive(width, ports, role);
    return 0;
} catch (...) {
    std::cerr << "playback cancellation probe failed\n";
    return 1;
}
