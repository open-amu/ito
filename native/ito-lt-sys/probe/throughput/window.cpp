// Samples use one piece-picker snapshot. Bare lag is the writing subset
// of that snapshot observed in the immediately following queue read.
#include "window.hpp"
#include "../fixture/network.hpp"
#include <libtorrent/alert_types.hpp>
#include <libtorrent/magnet_uri.hpp>
#include <algorithm>
#include <iostream>

namespace throughput::window {
namespace {
using namespace std::chrono_literals;
using Clock = std::chrono::steady_clock;

int plaintext(lt::torrent_handle const& handle, Trial const& trial, bool check_ports)
{
    std::vector<lt::peer_info> peers;
    handle.get_peer_info(peers);
    int ready = 0;
    for (auto const& peer : peers) {
        using info = lt::peer_info;
        if (peer.flags & (info::handshake | info::connecting)) continue;
        ensure(peer.ip.address() == lt::make_address("127.0.0.1")
               && !(peer.flags & (info::rc4_encrypted | info::plaintext_encrypted)));
        if (check_ports) {
            ensure(std::find(trial.ports.begin(), trial.ports.end(), peer.ip.port()) != trial.ports.end());
        }
        ++ready;
    }
    return ready;
}

lt::torrent_status inspect(lt::session& session, lt::torrent_handle const& handle)
{
    std::vector<lt::alert*> alerts;
    session.pop_alerts(&alerts);
    for (auto const* event : alerts) {
#ifdef _WIN32
        probe::check_listener(event);
#endif
        ensure(!lt::alert_cast<lt::alerts_dropped_alert>(event)
               && !lt::alert_cast<lt::hash_failed_alert>(event)
               && !lt::alert_cast<lt::file_error_alert>(event)
               && !lt::alert_cast<lt::session_error_alert>(event));
    }
    auto status = handle.status(lt::torrent_handle::query_pieces);
    ensure(!status.errc);
    return status;
}

void ready(lt::session& session, lt::torrent_handle const& handle, Trial const& trial)
{
    auto const deadline = Clock::now() + trial.timeout;
    while (Clock::now() < deadline) {
        auto const status = inspect(session, handle);
        ensure(status.total_payload_download == 0);
        if (trial.source()) {
            if (status.is_seeding && session.listen_port()) {
                lt::add_torrent_params identity;
                identity.info_hashes = handle.info_hashes();
                std::cout << "source " << session.listen_port() << " "
                          << lt::make_magnet_uri(identity) << std::endl;
                return;
            }
        } else if (status.has_metadata && status.state == lt::torrent_status::downloading
                   && plaintext(handle, trial, true) == static_cast<int>(trial.ports.size())) {
            auto const info = handle.torrent_file();
            ensure(info && info->num_files() == 1 && info->total_size() == trial.fixture.bytes
                   && info->piece_length() == trial.fixture.width);
            std::cout << "ready " << session.listen_port() << " " << trial.ports.size() << std::endl;
            return;
        }
        session.wait_for_alert(1ms);
    }
    throw std::runtime_error("peer setup timed out");
}

std::int64_t lag(lt::torrent_handle const& handle, lt::torrent_status const& status)
{
    std::int64_t pending = 0;
    for (auto const& piece : handle.get_download_queue()) {
        if (!status.pieces[piece.piece_index]) continue;
        for (int block = 0; block < piece.blocks_in_piece; ++block) {
            auto const& info = piece.blocks[block];
            if (info.state == lt::block_info::writing) pending += info.block_size;
        }
    }
    return pending;
}

void report(lt::session& session, lt::torrent_handle const& handle, Trial const& trial, bool complete)
{
    auto const deadline = Clock::now() + trial.timeout;
    auto status = inspect(session, handle);
    while (complete && !status.is_seeding) {
        ensure(Clock::now() < deadline);
        session.wait_for_alert(1ms);
        status = inspect(session, handle);
    }
    ensure(status.num_pieces == status.pieces.count());
    auto const& sample = trial.fixture;
    auto const last = lt::piece_index_t{static_cast<int>((sample.bytes - 1) / sample.width)};
    auto const extra = (sample.width - sample.bytes % sample.width) % sample.width;
    auto const verified = std::int64_t(status.num_pieces) * sample.width
        - (status.pieces[last] ? extra : 0);
    auto const accepted = trial.role == Role::ceiling ? status.total_payload_download : verified;
    auto const pending = trial.candidate() ? lag(handle, status) : 0;
    ensure(!complete || (verified == sample.bytes && status.total_payload_download >= verified));
    std::cout << "sample " << accepted << " " << status.total_payload_upload << " "
              << pending << " " << plaintext(handle, trial, false) << std::endl;
}
}

void drive(lt::session& session, lt::torrent_handle const& handle, Trial const& trial)
{
    ready(session, handle, trial);
    bool running = false;
    std::string command;
    while (std::getline(std::cin, command)) {
        if (command == "retire") {
            if (trial.source()) ensure(inspect(session, handle).total_payload_download == 0);
            return;
        }
        if (command == "sent" && trial.source()) {
            auto const status = inspect(session, handle);
            ensure(status.total_payload_download == 0);
            auto const limits = verify(session, handle, trial.caps());
            std::cout << "sent " << status.total_payload_upload << " " << status.total_payload_download
                      << " " << limits.upload << " " << limits.download << std::endl;
            continue;
        }
        ensure(!trial.source());
        if (command == "limits" && !running && trial.role == Role::seed_candidate) {
            auto const limits = verify(session, handle, trial.caps(), true);
            std::cout << "limits " << limits.download << " " << limits.upload << std::endl;
        } else if (command == "go" && !running) {
            running = true;
            handle.unset_flags(lt::torrent_flags::upload_mode);
        } else if (command == "sample" || (command == "complete" && running)) {
            report(session, handle, trial, command == "complete");
        } else throw std::runtime_error("invalid request");
    }
    throw std::runtime_error("abandoned participant");
}
}
