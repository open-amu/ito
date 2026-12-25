// A choked peer may still request allowed-fast pieces. Exercise the
// production admission chain on a real outgoing connection and prove that
// the request reached the session before checking that it was blocked.
#pragma once

#include "../length.hpp"
#include "fixture.hpp"
#include "../../../cpp/session/offline.hpp"
#include "../../../cpp/torrent/policy.hpp"
#ifdef _WIN32
#include "../../../cpp/torrent/loopback/port.hpp"
#endif
#include <libtorrent/alert_types.hpp>
#include <libtorrent/disabled_disk_io.hpp>
#include <libtorrent/session_stats.hpp>
#include <libtorrent/torrent_status.hpp>

namespace contract::torrent {
namespace upload {
inline lt::session_params settings(bool listener)
{
    using sp = lt::settings_pack;
    auto params = ito::native::offline_settings(128);
    params.disk_io_constructor = lt::disabled_disk_io_constructor;
    auto const local = lt::make_address("127.0.0.1");
    params.ip_filter.add_rule(local, local, 0);
    params.settings.set_str(sp::outgoing_interfaces, "127.0.0.1");
    params.settings.set_bool(sp::enable_incoming_tcp, listener);
    params.settings.set_bool(sp::enable_outgoing_tcp, !listener);
    params.settings.set_bool(sp::close_redundant_connections, false);
    params.settings.set_int(sp::alert_mask, lt::alert_category::incoming_request
                            | lt::alert_category::error | lt::alert_category::status);
    if (listener) {
#ifdef _WIN32
        auto const address = ito::native::torrent::loopback::listener(params.settings);
        params.settings.set_str(sp::listen_interfaces, address);
#else
        params.settings.set_str(sp::listen_interfaces, "127.0.0.1:0");
#endif
    }
    // Deliberately allow a request even when the peer is still choked.
    else params.settings.set_int(sp::allowed_fast_set_size, 1);
    return params;
}

inline lt::torrent_handle add(lt::session& session, bool owns_piece, bool guarded)
{
    auto const bytes = metadata();
    auto params = ito::native::torrent::admission(ito::native::torrent::parse(
        reinterpret_cast<uint8_t const*>(bytes.data()), contract::abi_length(bytes.size())));
    verify(bool(params.ti), "missing one-piece torrent");
    // Keep the exact layout and flags identical in the positive control.
    if (!guarded) params.extensions.clear();
    params.file_priorities.front() = lt::default_priority;
    params.flags &= ~(lt::torrent_flags::upload_mode | lt::torrent_flags::default_dont_download);
    // The disabled disk simulates a stale picker and performs no file I/O.
    params.have_pieces.resize(1, owns_piece);
    return session.add_torrent(params);
}

inline bool accepted(bool guarded)
{
    using namespace std::chrono_literals;
    lt::session client(settings(true));
    lt::session owner(settings(false));
    auto const downloader = add(client, false, false);
    auto const publisher = add(owner, true, guarded);
    auto const deadline = std::chrono::steady_clock::now() + 8s;
    while (!client.listen_port() || !publisher.have_piece(lt::piece_index_t{0})
           || downloader.status({}).state != lt::torrent_status::downloading) {
        verify(std::chrono::steady_clock::now() < deadline, "loopback peers not ready");
        std::this_thread::yield();
    }
    publisher.connect_peer({lt::make_address("127.0.0.1"), client.listen_port()});
    // libtorrent counts requests before invoking extensions, and posts
    // incoming_request_alert only after putting one in the upload queue.
    // A later stats sample on the same network thread fences that decision.
    auto const requests = lt::find_metric_idx("peer.piece_requests");
    verify(requests >= 0, "missing incoming request counter");
    bool queued = false;
    bool observed = false;
    while (!observed) {
        verify(std::chrono::steady_clock::now() < deadline, "peer never requested the piece");
        owner.wait_for_alert(20ms);
        owner.post_session_stats();
        owner.get_torrents();
        std::vector<lt::alert*> alerts;
        owner.pop_alerts(&alerts);
        for (auto const* alert : alerts) {
            verify(!lt::alert_cast<lt::alerts_dropped_alert>(alert), "lost upload evidence");
            if (auto const* request = lt::alert_cast<lt::incoming_request_alert>(alert)) {
                verify(request->handle == publisher && request->req.piece == lt::piece_index_t{0}
                       && request->req.start == 0 && request->req.length == 3,
                       "unexpected request");
                queued = true;
            }
            if (auto const* stats = lt::alert_cast<lt::session_stats_alert>(alert))
                observed = stats->counters()[requests] > 0;
        }
    }
    return queued;
}
}

inline void outbound_payload_is_blocked()
{
    verify(upload::accepted(false), "control did not queue an upload");
    verify(!upload::accepted(true), "outgoing peer obtained an upload");
}
}
