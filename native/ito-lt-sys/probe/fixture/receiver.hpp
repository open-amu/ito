// An independent consumer connects only to the managed listener. The
// supervisor supplies a port, never a path into the writer's directory.
#pragma once

#include "network.hpp"

#include <libtorrent/add_torrent_params.hpp>
#include <libtorrent/alert_types.hpp>
#include <libtorrent/session.hpp>
#include <libtorrent/torrent_info.hpp>
#include <libtorrent/torrent_status.hpp>

#include <chrono>
#include <filesystem>
#include <iostream>
#include <stdexcept>
#include <string_view>

namespace probe {

inline lt::session_params isolated(Role role, bool encrypted)
{
    using sp = lt::settings_pack;
    auto params = loopback(role);
    auto& settings = params.settings;
    auto const mode = encrypted ? sp::pe_forced : sp::pe_disabled;
    settings.set_int(sp::in_enc_policy, mode);
    settings.set_int(sp::out_enc_policy, mode);
    settings.set_int(sp::allowed_enc_level, encrypted ? sp::pe_rc4 : sp::pe_plaintext);
    auto mask = lt::alert_category::error | lt::alert_category::status
        | lt::alert_category::connect | lt::alert_category::peer | lt::alert_category::block_progress;
    settings.set_int(sp::alert_mask, mask);
    return params;
}

inline int receive(std::filesystem::path const& directory, std::string_view purpose, int port,
                   lt::piece_index_t first, lt::piece_index_t complementary)
{
    using namespace std::chrono_literals;
    bool const plain = purpose == "clear";
    bool const boundary = purpose == "boundary";
    bool const neighbor = purpose == "blocked-next";
    bool const blocked = purpose == "blocked" || boundary || neighbor;
    bool const piece = purpose == "piece";
    bool gated = purpose == "observed";
    if (port <= 0 || port > 65535 || (!plain && !blocked && !piece && !gated && purpose != "receive"))
        throw std::invalid_argument("unexpected receiver parameters");

    auto const incoming = directory / "incoming";
    if (!std::filesystem::create_directory(incoming))
        throw std::runtime_error("expected a fresh receiver");
    lt::session session(isolated(Role::client, !plain));
    lt::add_torrent_params params;
    params.ti = std::make_shared<lt::torrent_info>((directory / "seed.torrent").u8string());
    params.save_path = incoming.u8string();
    params.flags &= ~(lt::torrent_flags::paused | lt::torrent_flags::auto_managed);
    params.flags |= lt::torrent_flags::disable_pex | lt::torrent_flags::disable_dht
        | lt::torrent_flags::disable_lsd;
    if (gated) params.flags |= lt::torrent_flags::upload_mode;
    // The first interior piece may already be cached. The complementary
    // piece forces a separate read without revoking the upload grant.
    auto const interior = neighbor ? complementary : first;
    auto const target = boundary ? lt::piece_index_t{0} : interior;
    if (piece || blocked) {
        params.piece_priorities.assign(params.ti->num_pieces(), lt::dont_download);
        params.piece_priorities[static_cast<int>(target)] = lt::default_priority;
    }
    auto const handle = session.add_torrent(params);
    auto const until = std::chrono::steady_clock::now() + 90s;
    bool connected = false;
    bool encrypted = false;
    bool requested = false;
    while (std::chrono::steady_clock::now() < until) {
        session.wait_for_alert(50ms);
        std::vector<lt::alert*> alerts;
        session.pop_alerts(&alerts);
        bool lost = false;
        for (auto const* alert : alerts) {
            if (lt::alert_cast<lt::alerts_dropped_alert>(alert)
                || lt::alert_cast<lt::hash_failed_alert>(alert)
                || lt::alert_cast<lt::file_error_alert>(alert)
                || lt::alert_cast<lt::session_error_alert>(alert))
                throw std::runtime_error("receiver verification failed");
            if (auto const* request = lt::alert_cast<lt::block_downloading_alert>(alert))
                requested = request->piece_index == target;
            if (lt::alert_cast<lt::peer_disconnected_alert>(alert)
                || lt::alert_cast<lt::peer_error_alert>(alert))
                lost = true;
            if (lt::alert_cast<lt::torrent_checked_alert>(alert)) {
                if (connected || handle.status().num_pieces != 0)
                    throw std::runtime_error("expected a fresh picker");
                handle.connect_peer({lt::make_address("127.0.0.1"), static_cast<unsigned short>(port)});
                connected = true;
            }
        }
        if (!connected) continue;
        auto const status = handle.status();
        if (status.errc || ((plain || blocked) && status.total_payload_download != 0))
            throw std::runtime_error("unexpected receiver status");
        if (lost && plain) {
            std::cout << "rejected" << std::endl;
            return 0;
        }
        std::vector<lt::peer_info> peers;
        handle.get_peer_info(peers);
        for (auto const& peer : peers) {
            using info = lt::peer_info;
            if (peer.flags & (info::handshake | info::connecting)) continue;
            if (plain || !(peer.flags & info::rc4_encrypted))
                throw std::runtime_error("unexpected protocol");
            encrypted = true;
        }
        // An entire short upload can otherwise finish between two sender
        // observations. Keep the picker closed until both see the handshake.
        if (gated && encrypted) {
            std::string response;
            if (status.total_payload_download != 0 || !std::getline(std::cin, response)
                || response != "observed")
                throw std::runtime_error("missing incoming peer observation");
            handle.unset_flags(lt::torrent_flags::upload_mode);
            gated = false;
        }
        if (blocked && requested) {
            // Wait for the supervisor to observe the managed driver's
            // rejection. The libtorrent network thread remains active.
            std::string response;
            if (!std::getline(std::cin, response) || response != "denied")
                throw std::runtime_error("missing denial");
            std::cout << handle.status().total_payload_download << std::endl;
            return 0;
        }
        // A second have_piece() call may observe a completion newer than
        // the byte counter. Accept both facts only from the same readback.
        bool const complete = piece
            ? status.pieces.size() > static_cast<int>(target) && status.pieces[target]
            : status.is_seeding;
        if (encrypted && complete) {
            std::cout << status.total_payload_download << std::endl;
            return 0;
        }
    }
    throw std::runtime_error("receiver timed out");
}
}
